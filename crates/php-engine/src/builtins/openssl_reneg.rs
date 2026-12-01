//! Server-side TLS renegotiation rate limiting (`php_openssl_limit_handshake_reneg`).
//!
//! OpenSSL calls the info callback from inside `SSL_read`/`SSL_accept`. The
//! callback only updates the token bucket. The PHP `reneg_limit_callback` runs
//! afterwards, once that call has returned, with the stream resource the read
//! was issued on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_int;
use std::rc::Rc;

use openssl::ssl::SslRef;
use openssl_sys::SSL;

use crate::vm::Vm;
use crate::zval::Zval;

/// `ForeignTypeRef::as_ptr`: `SslRef` is `#[repr(transparent)]` over the `SSL*`.
fn ssl_ptr(ssl: &SslRef) -> *mut SSL {
    ssl as *const SslRef as *mut SSL
}

const SSL_CB_HANDSHAKE_START: c_int = 0x10;

struct Session {
    limit: i64,
    window: i64,
    prev: i64,
    tokens: i64,
    pending_notify: bool,
    callback: Option<Zval>,
}

thread_local! {
    static PREPARED: RefCell<Option<Zval>> = RefCell::new(None);
    static SESSIONS: RefCell<HashMap<usize, Session>> = RefCell::new(HashMap::new());
    /// Set from the info callback, which runs inside `SSL_read`/`SSL_accept`.
    /// `after_read` takes it. Kept apart from the session map so a drop of the
    /// `SSL*` between the callback and the read's return cannot lose the notice.
    static PENDING: RefCell<Option<Option<Zval>>> = RefCell::new(None);
}

unsafe extern "C" {
    fn SSL_set_info_callback(
        ssl: *mut SSL,
        cb: Option<unsafe extern "C" fn(*const SSL, c_int, c_int)>,
    );
}

/// The `reneg_limit_callback` for the next server handshake. `arm` consumes it.
pub fn prepare(callback: Option<Zval>) {
    PREPARED.with(|slot| *slot.borrow_mut() = callback);
}

/// Drop a prepared callback when the handshake never reaches `arm`.
pub fn discard() {
    PREPARED.with(|slot| {
        slot.borrow_mut().take();
    });
}

/// `SSL*` identity for the renegotiation bucket.
pub fn key(ssl: &SslRef) -> usize {
    ssl_ptr(ssl) as usize
}

/// Install the info callback on a server `SSL`. A negative limit disables it,
/// matching `php_openssl_init_server_reneg_limit`.
pub fn arm(ssl: &SslRef, limit: i64, window: i64) {
    let callback = PREPARED.with(|slot| slot.borrow_mut().take());
    if limit < 0 {
        return;
    }
    let ptr = key(ssl);
    SESSIONS.with(|sessions| {
        sessions.borrow_mut().insert(
            ptr,
            Session {
                limit,
                window,
                prev: 0,
                tokens: 0,
                pending_notify: false,
                callback,
            },
        );
    });
    unsafe {
        SSL_set_info_callback(ssl_ptr(ssl), Some(info_cb));
    }
}

/// The session is gone; drop its bucket so the pointer cannot be reused.
pub fn forget(ptr: usize) {
    SESSIONS.with(|sessions| {
        if let Ok(mut sessions) = sessions.try_borrow_mut() {
            sessions.remove(&ptr);
        }
    });
}

/// After `SSL_read` returns: run a pending limit notification.
/// `true` means the socket must be shut down and the read reported as EOF.
pub fn after_read(vm: &mut Vm, owner_id: i64, ssl_ptr: usize) -> bool {
    let queued = PENDING.with(|pending| pending.borrow_mut().take());
    let callback = queued.or_else(|| {
        SESSIONS.with(|sessions| {
            let mut sessions = sessions.borrow_mut();
            // The info callback keys the bucket by the `SSL*` OpenSSL passed in.
            // A read whose `SslRef` address does not match still belongs to that
            // handshake: take the pending bucket rather than dropping the notice.
            let key = if sessions.get(&ssl_ptr).is_some_and(|s| s.pending_notify) {
                Some(ssl_ptr)
            } else {
                sessions
                    .iter()
                    .find(|(_, session)| session.pending_notify)
                    .map(|(key, _)| *key)
            };
            let Some(key) = key else {
                return None;
            };
            let session = sessions.get_mut(&key)?;
            session.pending_notify = false;
            Some(session.callback.clone())
        })
    });
    let Some(callback) = callback else {
        return false;
    };
    let keep = match callback {
        None => {
            let fname = vm.current_function_name();
            vm.docref_warning(
                &fname,
                b"SSL: client-initiated handshake rate limit exceeded by peer",
            );
            false
        }
        Some(callback) => invoke(vm, owner_id, &callback),
    };
    if keep {
        SESSIONS.with(|sessions| {
            if let Some(session) = sessions.borrow_mut().get_mut(&ssl_ptr) {
                session.pending_notify = false;
            }
        });
        false
    } else {
        true
    }
}

fn invoke(vm: &mut Vm, owner_id: i64, callback: &Zval) -> bool {
    let Some(resource) = (owner_id > 0)
        .then(|| {
            vm.resources.iter().find_map(|weak| {
                let resource = weak.upgrade()?;
                (resource.id == owner_id).then_some(resource)
            })
        })
        .flatten()
    else {
        vm.warn("SSL: failed invoking reneg limit notification callback");
        return false;
    };
    // Closing the stream inside the callback would free it under SSL_read's
    // caller (xp_ssl.c sets PHP_STREAM_FLAG_NO_FCLOSE).
    let previous = resource.no_fclose.replace(true);
    let returned = vm.call_value(callback, vec![Zval::Resource(Rc::clone(&resource))]);
    resource.no_fclose.set(previous);
    match returned {
        // Only IS_TRUE suppresses the close. null, false and other values do not.
        Some(Zval::Bool(true)) => true,
        None => {
            vm.warn("SSL: failed invoking reneg limit notification callback");
            false
        }
        Some(_) => false,
    }
}

/// `php_openssl_info_callback`: the initial handshake is never rate-limited.
unsafe extern "C" fn info_cb(ssl: *const SSL, where_: c_int, _ret: c_int) {
    if where_ & SSL_CB_HANDSHAKE_START == 0 {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    SESSIONS.with(|sessions| {
        let Ok(mut sessions) = sessions.try_borrow_mut() else {
            return;
        };
        let Some(session) = sessions.get_mut(&(ssl as usize)) else {
            return;
        };
        if session.prev == 0 {
            session.prev = now;
            return;
        }
        let elapsed = now.saturating_sub(session.prev);
        session.prev = now;
        if session.window != 0 {
            session.tokens -= elapsed.saturating_mul(session.limit / session.window);
        }
        if session.tokens < 0 {
            session.tokens = 0;
        }
        session.tokens += 1;
        if session.tokens > session.limit {
            session.pending_notify = true;
            let callback = session.callback.clone();
            PENDING.with(|pending| *pending.borrow_mut() = Some(callback));
        }
    });
}
