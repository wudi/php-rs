//! PECL amqp 2.3.0: an AMQP 0-9-1 client.
//!
//! `proto` implements the protocol without VM types. `state` ties protocol
//! connections to PHP objects, `events` dispatches asynchronous methods and
//! `values` converts field tables. The remaining modules bind PHP classes.

#![forbid(unsafe_code)]

mod channel;
mod connection;
mod declarations;
mod entity;
mod envelope;
mod events;
mod exchange;
mod helpers;
mod io;
mod proto;
mod queue;
mod state;
mod values;

use crate::extension::{ExtensionDefinition, ProcessContext, ProcessData};

use super::ext_kit::info_rows;
use declarations::{CLASSES, CONSTANTS, INI};

fn init_process(_ctx: &ProcessContext<'_>) -> Result<ProcessData, String> {
    Ok(ProcessData::new(state::Pool::default))
}

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("amqp")
    .with_version(|| "2.3.0")
    .with_info(|_, _| {
        info_rows(&[
            ("Version", "2.3.0"),
            ("AMQP protocol version", "0-9-1"),
            ("librabbitmq version", "pure-rust (0.18 compatible)"),
            ("Default max channels per connection", "256"),
            ("Default max frame size", "131072"),
            ("Default heartbeats interval", "0"),
        ])
    })
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_classes(CLASSES)
    .with_process_init(init_process)
    .with_request_hooks(None, Some(state::release_leases));
