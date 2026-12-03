//! Ports browser admission from `server/legacy/server/common/websocket-capacity.ts`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use uuid::Uuid;

pub(crate) struct WebSocketAdmissionController {
    max_connections: usize,
    reservations: RefCell<HashSet<Uuid>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AdmissionRejection {
    HardCapacity,
    DuplicateConnection,
    UnknownReservation,
}

impl AdmissionRejection {
    pub(crate) const fn reason(&self) -> &'static str {
        match self {
            Self::HardCapacity => "hard-capacity",
            Self::DuplicateConnection => "duplicate-connection",
            Self::UnknownReservation => "unknown-reservation",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("WebSocket maximum must be a positive integer")]
pub(crate) struct InvalidWebSocketCapacity;

pub(crate) struct Reservation {
    id: Uuid,
    admission: Rc<WebSocketAdmissionController>,
}

impl WebSocketAdmissionController {
    pub(crate) fn new(max_connections: usize) -> Result<Rc<Self>, InvalidWebSocketCapacity> {
        if max_connections == 0 {
            return Err(InvalidWebSocketCapacity);
        }
        Ok(Rc::new(Self {
            max_connections,
            reservations: RefCell::new(HashSet::new()),
        }))
    }

    pub(crate) fn try_reserve(
        self: &Rc<Self>,
        id: Uuid,
    ) -> Result<Reservation, AdmissionRejection> {
        let mut ids = self.reservations.borrow_mut();
        if ids.contains(&id) {
            return Err(AdmissionRejection::DuplicateConnection);
        }
        if ids.len() >= self.max_connections {
            return Err(AdmissionRejection::HardCapacity);
        }
        ids.insert(id);
        Ok(Reservation {
            id,
            admission: Rc::clone(self),
        })
    }

    fn confirm(&self, id: Uuid) -> Result<(), AdmissionRejection> {
        if self.reservations.borrow().contains(&id) {
            Ok(())
        } else {
            Err(AdmissionRejection::UnknownReservation)
        }
    }
}

impl Reservation {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }

    pub(crate) fn confirm(&self) -> Result<(), AdmissionRejection> {
        self.admission.confirm(self.id)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.admission.reservations.borrow_mut().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admits_primary_sockets_up_to_the_hard_limit() {
        let capacity = WebSocketAdmissionController::new(2).unwrap();
        let _first = capacity.try_reserve(Uuid::from_u128(1)).unwrap();
        let _second = capacity.try_reserve(Uuid::from_u128(2)).unwrap();
        assert_eq!(
            capacity.try_reserve(Uuid::from_u128(3)).err(),
            Some(AdmissionRejection::HardCapacity)
        );
    }

    #[test]
    fn tracks_pending_and_active_reservations_with_exact_release_semantics() {
        let capacity = WebSocketAdmissionController::new(1).unwrap();
        let id = Uuid::from_u128(1);
        let replacement = Uuid::from_u128(2);
        assert_eq!(
            capacity.confirm(replacement),
            Err(AdmissionRejection::UnknownReservation)
        );
        let first = capacity.try_reserve(id).unwrap();
        assert_eq!(first.id(), id);
        assert_eq!(
            capacity.try_reserve(id).err(),
            Some(AdmissionRejection::DuplicateConnection)
        );
        assert_eq!(
            capacity.try_reserve(replacement).err(),
            Some(AdmissionRejection::HardCapacity)
        );
        assert_eq!(first.confirm(), Ok(()));
        assert_eq!(first.confirm(), Ok(()));
        assert_eq!(
            capacity.try_reserve(id).err(),
            Some(AdmissionRejection::DuplicateConnection)
        );
        assert_eq!(capacity.reservations.borrow().len(), 1);
        drop(first);
        assert_eq!(
            capacity.confirm(id),
            Err(AdmissionRejection::UnknownReservation)
        );
        assert!(capacity.reservations.borrow().is_empty());
        assert!(capacity.try_reserve(replacement).is_ok());
    }

    #[test]
    fn releases_failed_upgrades_so_later_reservations_can_proceed() {
        let capacity = WebSocketAdmissionController::new(1).unwrap();
        let failed = capacity.try_reserve(Uuid::from_u128(1)).unwrap();
        drop(failed);
        let next = Uuid::from_u128(2);
        let next_reservation = capacity.try_reserve(next).unwrap();
        assert_eq!(next_reservation.confirm(), Ok(()));
        drop(next_reservation);
        assert_eq!(
            capacity.confirm(next),
            Err(AdmissionRejection::UnknownReservation)
        );
        assert!(capacity.try_reserve(next).is_ok());
    }

    #[test]
    fn rejects_invalid_capacity_limits() {
        let error = WebSocketAdmissionController::new(0).err().unwrap();
        assert_eq!(
            error.to_string(),
            "WebSocket maximum must be a positive integer"
        );
    }
}
