use std::rc::Rc;
use std::time::Duration;

use garcon_contract::executor_connection_url::{
    ExecutorSocketUrlError, ExecutorSocketUrlOptions, parse_executor_socket_url,
};
use tokio::task::spawn_local;
use tokio::time::{Instant, sleep_until};

use crate::link_handshake::LinkDialTarget;
use crate::message_session::SessionError;
use crate::noise_ws::{
    NoiseClientOptions, NoiseConnection, NoiseReadyState, connect_noise_web_socket,
};
use crate::rpc_lane::RpcLane;
use crate::session_transport::SessionTransport;

use super::{REDIAL_DELAYS_MS, WebSocketLink, link_error};

impl WebSocketLink {
    pub fn dial_bulk(
        self: &Rc<Self>,
        primary: &Rc<SessionTransport>,
        id: &str,
    ) -> Result<(), SessionError> {
        let invalid = || link_error("Bulk dial is not authorized");
        let url = {
            let state = self.state.borrow();
            if state.disposed
                || state.quiescing
                || state.bulk_dial.is_some()
                || state.bulk.is_some()
                || !state
                    .bulk_grant
                    .as_ref()
                    .is_some_and(|grant| Rc::ptr_eq(&grant.primary, primary) && grant.id == id)
            {
                return Err(invalid());
            }
            state.dial_url.clone().ok_or_else(invalid)?
        };
        let socket = self.connect_noise(
            &url,
            LinkDialTarget {
                lane: RpcLane::Bulk,
                session_id: Some(id.to_owned()),
                primary_session_id: Some(primary.id.clone()),
            },
        )?;
        if socket.ready_state() != NoiseReadyState::Closed {
            self.state.borrow_mut().bulk_dial = Some(Rc::clone(&socket));
            self.track_socket(socket, None);
        }
        Ok(())
    }

    pub fn dial(self: &Rc<Self>, address: &str) -> Result<(), SessionError> {
        if self.is_dialer() || self.quiescing() {
            return Err(link_error("Executor dial loop cannot start"));
        }
        parse_executor_socket_url(
            address,
            ExecutorSocketUrlOptions {
                no_tls: self.options.no_tls,
                allow_placeholder: true,
            },
        )
        .map_err(|error| {
            link_error(match error {
                ExecutorSocketUrlError::InvalidAddress => "Invalid URL",
                ExecutorSocketUrlError::UnsupportedScheme => {
                    "Executor connections require TLS unless no-TLS mode is explicit"
                }
                ExecutorSocketUrlError::CredentialsOrFragment => {
                    "Executor network URL must not contain userinfo or a fragment"
                }
                ExecutorSocketUrlError::UnspecifiedAddress => {
                    "Replace the unspecified address with a reachable hostname or IP"
                }
            })
        })?;
        {
            let mut state = self.state.borrow_mut();
            state.dialing = true;
            state.dial_url = Some(address.to_owned());
        }
        self.connect_primary(address)
    }

    fn connect_primary(self: &Rc<Self>, url: &str) -> Result<(), SessionError> {
        if self.quiescing() {
            return Ok(());
        }
        let socket = self.connect_noise(
            url,
            LinkDialTarget {
                lane: RpcLane::Primary,
                session_id: None,
                primary_session_id: None,
            },
        )?;
        if socket.ready_state() != NoiseReadyState::Closed {
            self.track_socket(Rc::clone(&socket), None);
        }
        let weak = Rc::downgrade(self);
        spawn_local(async move {
            socket.closed().await;
            if let Some(link) = weak.upgrade() {
                link.schedule_redial();
            }
        });
        Ok(())
    }

    fn schedule_redial(self: &Rc<Self>) {
        if self.quiescing() {
            return;
        }
        let delays = self
            .options
            .redial_delays_ms
            .as_deref()
            .unwrap_or(REDIAL_DELAYS_MS);
        let mut state = self.state.borrow_mut();
        let delay = delays[state.redials.min(delays.len() - 1)];
        state.redials += 1;
        let deadline = Instant::now() + Duration::from_millis(delay);
        let weak = Rc::downgrade(self);
        state.dial_timer = Some(spawn_local(async move {
            sleep_until(deadline).await;
            if let Some(link) = weak.upgrade() {
                let url = {
                    let mut state = link.state.borrow_mut();
                    state.dial_timer = None;
                    state.dial_url.clone()
                };
                if let Some(url) = url {
                    let _ = link.connect_primary(&url);
                }
            }
        }));
    }

    fn connect_noise(
        self: &Rc<Self>,
        url: &str,
        target: LinkDialTarget,
    ) -> Result<Rc<NoiseConnection>, SessionError> {
        let options = self.noise_options(Some(target));
        connect_noise_web_socket(
            url,
            NoiseClientOptions {
                psk: options.psk,
                context: options.context,
                limits: options.limits,
                on_message: options.on_message,
                on_open: options.on_open,
                on_error: options.on_error,
                on_close: options.on_close,
                tls: None,
                allow_unverified_tls: self.options.allow_unverified_tls,
                signal: None,
            },
        )
        .map_err(|error| Rc::new(error) as SessionError)
    }
}
