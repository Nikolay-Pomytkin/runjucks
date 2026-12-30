use runjucks_core::Environment;
use std::cell::RefCell;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard};

thread_local! {
    /// Environments locked by the current thread: address, value, and exclusive mode.
    static HELD: RefCell<Vec<(usize, *mut Environment, bool)>> = const { RefCell::new(Vec::new()) };
}

/// Allows JavaScript callbacks to render again through the same environment.
/// Nested mutation, and nested access while a mutation is in progress, return an error.
pub(crate) struct EnvMutex(Mutex<Environment>);

pub(crate) struct EnvGuard<'a> {
    guard: Option<MutexGuard<'a, Environment>>,
    value: *mut Environment,
    id: usize,
    exclusive: bool,
    _borrow: PhantomData<&'a Environment>,
}

impl EnvMutex {
    pub(crate) fn new(env: Environment) -> Self {
        Self(Mutex::new(env))
    }

    pub(crate) fn lock(&self) -> Result<EnvGuard<'_>, String> {
        self.acquire(false)
    }

    pub(crate) fn lock_mut(&self) -> Result<EnvGuard<'_>, String> {
        self.acquire(true)
    }

    fn acquire(&self, exclusive: bool) -> Result<EnvGuard<'_>, String> {
        let id = self as *const Self as usize;
        let held = HELD.with(|h| {
            h.borrow()
                .iter()
                .find(|(key, _, _)| *key == id)
                .map(|(_, value, m)| (*value, *m))
        });
        if let Some((value, outer_exclusive)) = held {
            if exclusive || outer_exclusive {
                return Err(
                    "cannot change the environment while it is rendering or access it during a change"
                        .to_string(),
                );
            }
            // SAFETY: this thread holds the outer shared lock, which prevents mutation
            // and cannot be released before this nested synchronous call returns.
            return Ok(EnvGuard {
                guard: None,
                value,
                id,
                exclusive: false,
                _borrow: PhantomData,
            });
        }
        let mut guard = self.0.lock().map_err(|e| e.to_string())?;
        let value: *mut Environment = &mut *guard;
        HELD.with(|h| h.borrow_mut().push((id, value, exclusive)));
        Ok(EnvGuard {
            guard: Some(guard),
            value,
            id,
            exclusive,
            _borrow: PhantomData,
        })
    }
}

impl Deref for EnvGuard<'_> {
    type Target = Environment;
    fn deref(&self) -> &Environment {
        // SAFETY: the guard owns the mutex or borrows the current thread's outer lock.
        unsafe { &*self.value }
    }
}

impl DerefMut for EnvGuard<'_> {
    fn deref_mut(&mut self) -> &mut Environment {
        assert!(self.exclusive, "environment guard is not exclusive");
        match self.guard.as_mut() {
            Some(guard) => guard,
            None => unreachable!("exclusive guard owns the mutex"),
        }
    }
}

impl Drop for EnvGuard<'_> {
    fn drop(&mut self) {
        if self.guard.is_some() {
            HELD.with(|h| h.borrow_mut().retain(|(key, _, _)| *key != self.id));
        }
        // Release the mutex only after clearing this thread's ownership record.
        self.guard.take();
    }
}
