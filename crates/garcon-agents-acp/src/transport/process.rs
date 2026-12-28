use super::*;

pub enum StdinReport {
    Accepted(Option<usize>),
    Closed,
    Pending(LocalBoxFuture<'static, io::Result<Option<usize>>>),
}

pub trait AcpStdin {
    fn write(&mut self, data: &[u8]) -> io::Result<StdinReport>;
    fn flush(&mut self) -> io::Result<StdinReport>;
}

pub type AcpStdinHandle = Rc<RefCell<dyn AcpStdin>>;

pub type ExitedFuture = LocalBoxFuture<'static, ExecutorResult<i32>>;

pub trait AcpProcess {
    fn stdin(&self) -> Option<AcpStdinHandle>;
    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin>>;
    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin>>;
    fn exited(&self) -> ExitedFuture;
    fn kill(&mut self, signal: AcpSignal);
}

pub(super) type ProcessExit = Shared<LocalBoxFuture<'static, Result<i32, Rc<dyn Error>>>>;

const EXIT_SITE: &str = "acp.transport.exit";

const EXIT_OBSERVE_SITE: &str = "acp.transport.exit.observe";

pub(super) struct TransportProcess {
    process: RefCell<Box<dyn AcpProcess>>,
    pub(super) exit: ProcessExit,
}

impl TransportProcess {
    pub(super) fn new(process: Box<dyn AcpProcess>) -> Rc<Self> {
        let exited = process.exited();
        let exit = contain_future(EXIT_SITE, async move {
            test_fault::maybe_panic(EXIT_OBSERVE_SITE);
            let result = exited.await;
            test_fault::maybe_panic(EXIT_SITE);
            result
        })
        .map(|contained| {
            contained
                .unwrap_or_else(|report| {
                    report.log(
                        &create_logger("acp:transport"),
                        "ACP process exit observation panicked",
                    );
                    Err(report.summary().into())
                })
                .map_err(Rc::<dyn Error>::from)
        })
        .boxed_local()
        .shared();
        Rc::new(Self {
            process: RefCell::new(process),
            exit,
        })
    }

    pub(super) fn wait(&self) -> ExitedFuture {
        Box::pin(
            self.exit
                .clone()
                .map(|result| result.map_err(|error| boxed(&error))),
        )
    }

    pub(super) fn stdin(&self) -> Option<AcpStdinHandle> {
        self.process.borrow().stdin()
    }
}

impl TerminatingProcess for TransportProcess {
    fn exited(&self) -> LocalBoxFuture<'static, Result<(), ()>> {
        let exited = self.exit.clone();
        Box::pin(async move { exited.await.map(|_| ()).map_err(|_| ()) })
    }

    fn kill(&self, signal: AcpSignal) -> io::Result<()> {
        self.process.borrow_mut().kill(signal);
        Ok(())
    }
}

pub struct AcpCommand {
    pub(super) process: Rc<TransportProcess>,
    child: Option<Rc<AcpChild>>,
}

impl AcpCommand {
    pub async fn spawn(
        command: Command,
        shutdown: Option<&AcpShutdown>,
        spawn_error: impl FnOnce(io::Error) -> Box<dyn Error>,
    ) -> ExecutorResult<Self> {
        let _admission = shutdown.map(AcpShutdown::admit).transpose()?;
        let prepared = match ProcessGroupChild::prepare(command).await {
            Ok(prepared) => prepared,
            Err(error) => return Err(spawn_error(error)),
        };
        Self::activate(prepared, shutdown, spawn_error).await
    }

    pub(super) async fn activate(
        prepared: PreparedProcessGroupChild,
        shutdown: Option<&AcpShutdown>,
        spawn_error: impl FnOnce(io::Error) -> Box<dyn Error>,
    ) -> ExecutorResult<Self> {
        if let Some(shutdown) = shutdown {
            shutdown.assert_open()?;
        }
        let spawned = prepared.activate().await.map_err(spawn_error)?;
        let process = TransportProcess::new(pipe::from_child(spawned));
        let child = shutdown.map(|scope| scope.register(process.clone()));
        Ok(Self { process, child })
    }

    pub fn take_stdout(&self) -> Option<Box<dyn AsyncRead + Unpin>> {
        self.process.process.borrow_mut().take_stdout()
    }

    pub fn take_stderr(&self) -> Option<Box<dyn AsyncRead + Unpin>> {
        self.process.process.borrow_mut().take_stderr()
    }

    pub fn wait(&self) -> ExitedFuture {
        self.process.wait()
    }

    pub fn terminate(&self) {
        if let Some(child) = &self.child {
            child.terminate(AcpSignal::Sigterm);
        } else {
            let _ = self.process.kill(AcpSignal::Sigterm);
        }
    }

    pub fn kill(&self) {
        if let Some(child) = &self.child {
            child.terminate(AcpSignal::Sigkill);
        } else {
            let _ = self.process.kill(AcpSignal::Sigkill);
        }
    }
}

impl Drop for AcpCommand {
    fn drop(&mut self) {
        if let Some(child) = &self.child
            && !matches!(self.process.exit.peek(), Some(Ok(_)))
        {
            child.terminate(AcpSignal::Sigterm);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpSpawnSpec {
    pub proxy: garcon_contract::provider_proxy::ProviderProxyPolicy,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: BTreeMap<String, Option<String>>,
}

pub type AcpSpawn = Rc<dyn Fn(&AcpSpawnSpec) -> ExecutorResult<Box<dyn AcpProcess>>>;
