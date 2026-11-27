//! Executable prototype for moving request state across safe coroutine calls.
//! Each wrapper is local to its Rust stack and owns the VM only while active.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::rc::{Rc, Weak};

use corosensei::{Coroutine, CoroutineResult, Yielder};

use super::Vm;

struct Transfer {
    vm: Box<Vm<'static>>,
    value: i64,
}

// The recovery slot is used only while a panic is unwinding toward a resumer.
// No normal read or write to the VM goes through this slot.
type Recovery = Cell<Option<Box<Vm<'static>>>>;
type Switch = Coroutine<Transfer, Transfer, Transfer>;
type Suspend = Yielder<Transfer, Transfer>;

struct Activation<'stack> {
    vm: Option<Box<Vm<'static>>>,
    recovery: Rc<Recovery>,
    yielder: Option<&'stack Suspend>,
    active: Rc<Cell<bool>>,
}

// A stand-in for the activation portion of a callback handle. It can be
// tested independently of C pointer erasure and the callback ABI.
struct ActivationToken(Weak<Cell<bool>>);

impl ActivationToken {
    fn is_active(&self) -> bool {
        self.0.upgrade().is_some_and(|flag| flag.get())
    }
}

struct RestoreOnUnwind<'a> {
    vm: &'a mut Option<Box<Vm<'static>>>,
    recovery: &'a Recovery,
    active: &'a Cell<bool>,
}

impl Drop for RestoreOnUnwind<'_> {
    fn drop(&mut self) {
        if self.vm.is_none() {
            *self.vm = self.recovery.take();
        }
        self.active.set(self.vm.is_some());
    }
}

impl<'stack> Activation<'stack> {
    fn root(vm: Box<Vm<'static>>) -> Self {
        Self::new(vm, Rc::new(Cell::new(None)), None)
    }

    fn new(vm: Box<Vm<'static>>, recovery: Rc<Recovery>, yielder: Option<&'stack Suspend>) -> Self {
        Self {
            vm: Some(vm),
            recovery,
            yielder,
            active: Rc::new(Cell::new(true)),
        }
    }

    fn token(&self) -> ActivationToken {
        ActivationToken(Rc::downgrade(&self.active))
    }

    fn vm(&mut self) -> &mut Vm<'static> {
        self.vm
            .as_deref_mut()
            .expect("request is active on this stack")
    }

    fn transfer(&mut self, value: i64) -> Transfer {
        let vm = self.vm.take().expect("request is active on this stack");
        self.active.set(false);
        Transfer { vm, value }
    }

    fn suspend(&mut self, value: i64) -> i64 {
        let yielder = self.yielder.expect("a root activation cannot suspend");
        let transfer = self.transfer(value);
        let incoming = yielder.suspend(transfer);
        self.vm = Some(incoming.vm);
        self.active.set(true);
        incoming.value
    }

    fn coroutine(&self, body: impl FnOnce(&mut Activation<'_>, i64) -> i64 + 'static) -> Fiber {
        let recovery = self.recovery.clone();
        Fiber {
            owner: Rc::downgrade(&recovery),
            switch: Switch::new(move |yielder, input| {
                let mut active = Activation::new(input.vm, recovery, Some(yielder));
                let value = body(&mut active, input.value);
                active.transfer(value)
            }),
        }
    }

    fn resume(&mut self, fiber: &mut Fiber, value: i64) -> Option<(bool, i64)> {
        if fiber.switch.done() || !fiber.owner.ptr_eq(&Rc::downgrade(&self.recovery)) {
            return None;
        }
        let outgoing = self.transfer(value);
        let restore = RestoreOnUnwind {
            vm: &mut self.vm,
            recovery: &self.recovery,
            active: &self.active,
        };
        let (done, incoming) = match fiber.switch.resume(outgoing) {
            CoroutineResult::Yield(transfer) => (false, transfer),
            CoroutineResult::Return(transfer) => (true, transfer),
        };
        *restore.vm = Some(incoming.vm);
        Some((done, incoming.value))
    }
}

impl Drop for Activation<'_> {
    fn drop(&mut self) {
        self.active.set(false);
        if self.yielder.is_some()
            && let Some(vm) = self.vm.take()
        {
            // Running coroutines normally return the state in their packet.
            // An unwind instead leaves it for the resumer's guard.
            debug_assert!(std::thread::panicking());
            assert!(self.recovery.replace(Some(vm)).is_none());
        }
    }
}

struct Fiber {
    owner: Weak<Recovery>,
    switch: Switch,
}

#[test]
fn a_suspended_child_can_resume_after_its_first_resumer_finishes() {
    let _request = crate::RequestGuard::begin();
    let mut root = Activation::root(Box::new(Vm::new()));
    let root_token = root.token();
    let a_token = Rc::new(Cell::new(None::<ActivationToken>));
    let b_token = Rc::new(Cell::new(None::<ActivationToken>));
    let suspended = Rc::new(Cell::new(None::<Fiber>));

    let mut a = root.coroutine({
        let a_token = a_token.clone();
        let b_token = b_token.clone();
        let suspended = suspended.clone();
        move |a, start| {
            assert!(!root_token.is_active());
            assert_eq!(start, 1);
            a.vm().precision = 13;
            a_token.set(Some(a.token()));
            let mut b = a.coroutine({
                let a_token = a_token.clone();
                move |b, start| {
                    let token = a_token.take().unwrap();
                    assert!(!token.is_active());
                    a_token.set(Some(token));
                    b_token.set(Some(b.token()));
                    assert_eq!(start, 2);
                    assert_eq!(b.vm().precision, 13);
                    b.vm().precision = 17;
                    assert_eq!(b.suspend(3), 6);
                    assert_eq!(b.vm().precision, 23);
                    7
                }
            });
            assert_eq!(a.resume(&mut b, 2), Some((false, 3)));
            assert_eq!(a.vm().precision, 17);
            suspended.set(Some(b));
            assert_eq!(a.suspend(4), 5);
            assert_eq!(a.vm().precision, 19);
            8
        }
    });

    assert_eq!(root.resume(&mut a, 1), Some((false, 4)));
    assert!(!a_token.take().unwrap().is_active());
    assert!(!b_token.take().unwrap().is_active());
    root.vm().precision = 19;
    assert_eq!(root.resume(&mut a, 5), Some((true, 8)));
    root.vm().precision = 23;
    let mut b = suspended.take().unwrap();
    assert_eq!(root.resume(&mut b, 6), Some((true, 7)));
    assert_eq!(root.vm().precision, 23);
}

#[test]
fn unwind_returns_the_live_request_and_cancelling_a_paused_child_does_not_touch_it() {
    let _request = crate::RequestGuard::begin();
    let mut root = Activation::root(Box::new(Vm::new()));
    let token = root.token();
    let mut other = root.coroutine(|active, _| {
        active.vm().precision = 37;
        active.suspend(1);
        panic!("running child panicked");
    });

    assert_eq!(root.resume(&mut other, 0), Some((false, 1)));
    assert!(token.is_active());
    let panic =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| root.resume(&mut other, 0)));
    assert!(panic.is_err());
    assert!(token.is_active());
    assert!(other.switch.done());
    assert_eq!(root.vm().precision, 37);
    assert!(root.recovery.take().is_none());

    let mut cancelled = root.coroutine(|active, _| {
        active.suspend(2);
        unreachable!("force_unwind must not resume the suspended body")
    });
    assert_eq!(root.resume(&mut cancelled, 0), Some((false, 2)));
    cancelled.switch.force_unwind();
    assert!(cancelled.switch.done());
    assert!(token.is_active());
    assert!(root.recovery.take().is_none());
    assert_eq!(root.vm().precision, 37);
}
