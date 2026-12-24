//! Shared plumbing for secondary windows.

use std::sync::{Arc, Mutex};

use rune::{Waker, WindowHandle};

/// Register the runtime and its inbox now, creating the OS window on the first open.
/// On Wayland even a window created with visibility off can appear in the task manager.
pub fn on_demand<S: 'static, T: 'static>(
    main: &mut rune::App<S>,
    key: &'static str,
    window: rune::App<T>,
) -> WindowHandle {
    let (_, handle) = main.window(rune::WindowSpec::from_app(key, window.windowless()));
    handle
}

/// Messages for a window that's drained when it polls: whatever posts wakes it.
pub struct Mailbox<T>(Arc<Mutex<(Vec<T>, Option<Waker>)>>);

impl<T> Clone for Mailbox<T> {
    fn clone(&self) -> Self {
        Mailbox(self.0.clone())
    }
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Mailbox(Arc::new(Mutex::new((Vec::new(), None))))
    }
}

impl<T> Mailbox<T> {
    fn lock(&self) -> std::sync::MutexGuard<'_, (Vec<T>, Option<Waker>)> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn post(&self, mail: T) {
        let mut inbox = self.lock();
        inbox.0.push(mail);
        if let Some(wake) = &inbox.1 {
            wake();
        }
    }

    pub fn take(&self) -> Vec<T> {
        std::mem::take(&mut self.lock().0)
    }

    pub fn pending(&self) -> bool {
        !self.lock().0.is_empty()
    }

    /// Who reads this mailbox: posting wakes it.
    pub fn set_waker(&self, waker: Waker) {
        self.lock().1 = Some(waker);
    }
}
