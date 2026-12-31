//! Named AMQP 0-9-1 class and method identifiers.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Method {
    pub class: u16,
    pub id: u16,
}

impl Method {
    pub const fn new(class: u16, id: u16) -> Self {
        Self { class, id }
    }

    /// The combined identifier used in diagnostics.
    pub const fn code(self) -> u32 {
        ((self.class as u32) << 16) | self.id as u32
    }
}

pub(crate) const CONNECTION: u16 = 10;
pub(crate) const CHANNEL: u16 = 20;
pub(crate) const EXCHANGE: u16 = 40;
pub(crate) const QUEUE: u16 = 50;
pub(crate) const BASIC: u16 = 60;
pub(crate) const CONFIRM: u16 = 85;
pub(crate) const TX: u16 = 90;

macro_rules! methods {
    ($($name:ident = $class:expr, $id:expr;)*) => {
        $(pub(crate) const $name: Method = Method::new($class, $id);)*
    };
}

methods! {
    CONNECTION_START = CONNECTION, 10;
    CONNECTION_START_OK = CONNECTION, 11;
    CONNECTION_TUNE = CONNECTION, 30;
    CONNECTION_TUNE_OK = CONNECTION, 31;
    CONNECTION_OPEN = CONNECTION, 40;
    CONNECTION_OPEN_OK = CONNECTION, 41;
    CONNECTION_CLOSE = CONNECTION, 50;
    CONNECTION_CLOSE_OK = CONNECTION, 51;

    CHANNEL_OPEN = CHANNEL, 10;
    CHANNEL_OPEN_OK = CHANNEL, 11;
    CHANNEL_CLOSE = CHANNEL, 40;
    CHANNEL_CLOSE_OK = CHANNEL, 41;

    EXCHANGE_DECLARE = EXCHANGE, 10;
    EXCHANGE_DECLARE_OK = EXCHANGE, 11;
    EXCHANGE_DELETE = EXCHANGE, 20;
    EXCHANGE_DELETE_OK = EXCHANGE, 21;
    EXCHANGE_BIND = EXCHANGE, 30;
    EXCHANGE_BIND_OK = EXCHANGE, 31;
    EXCHANGE_UNBIND = EXCHANGE, 40;
    EXCHANGE_UNBIND_OK = EXCHANGE, 51;

    QUEUE_DECLARE = QUEUE, 10;
    QUEUE_DECLARE_OK = QUEUE, 11;
    QUEUE_BIND = QUEUE, 20;
    QUEUE_BIND_OK = QUEUE, 21;
    QUEUE_PURGE = QUEUE, 30;
    QUEUE_PURGE_OK = QUEUE, 31;
    QUEUE_DELETE = QUEUE, 40;
    QUEUE_DELETE_OK = QUEUE, 41;
    QUEUE_UNBIND = QUEUE, 50;
    QUEUE_UNBIND_OK = QUEUE, 51;

    BASIC_QOS = BASIC, 10;
    BASIC_QOS_OK = BASIC, 11;
    BASIC_CONSUME = BASIC, 20;
    BASIC_CONSUME_OK = BASIC, 21;
    BASIC_CANCEL = BASIC, 30;
    BASIC_CANCEL_OK = BASIC, 31;
    BASIC_PUBLISH = BASIC, 40;
    BASIC_RETURN = BASIC, 50;
    BASIC_DELIVER = BASIC, 60;
    BASIC_GET = BASIC, 70;
    BASIC_GET_OK = BASIC, 71;
    BASIC_GET_EMPTY = BASIC, 72;
    BASIC_ACK = BASIC, 80;
    BASIC_REJECT = BASIC, 90;
    BASIC_RECOVER = BASIC, 110;
    BASIC_RECOVER_OK = BASIC, 111;
    BASIC_NACK = BASIC, 120;

    CONFIRM_SELECT = CONFIRM, 10;
    CONFIRM_SELECT_OK = CONFIRM, 11;

    TX_SELECT = TX, 10;
    TX_SELECT_OK = TX, 11;
    TX_COMMIT = TX, 20;
    TX_COMMIT_OK = TX, 21;
    TX_ROLLBACK = TX, 30;
    TX_ROLLBACK_OK = TX, 31;
}
