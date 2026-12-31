//! AMQP 0-9-1 protocol client. PHP bindings stay outside this module.

mod client;
mod error;
mod methods;
mod transport;
mod wire;

pub(crate) use client::{
    Bind, BindOp, Client, Command, Confirm, Delivery, Event, Publish, Returned,
};
pub(crate) use error::{
    AmqpError, ConnectParams, ErrorKind, Result, SOCKET_ERROR, WRONG_METHOD, timeout_opt,
};
pub(crate) use wire::{BasicProperties, Field, Table};
