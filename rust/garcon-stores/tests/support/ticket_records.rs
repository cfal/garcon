//! Shared by the ticket integration tests.

use garcon_contract::tickets::Ticket;
use serde::Serialize;

pub fn same_ticket(left: &Ticket<impl Serialize>, right: &Ticket<impl Serialize>) -> bool {
    // The read projection can omit the description.
    let fields = |mut ticket: serde_json::Value| {
        ticket.as_object_mut().unwrap().shift_remove("description");
        ticket
    };
    fields(serde_json::to_value(left).unwrap()) == fields(serde_json::to_value(right).unwrap())
}
