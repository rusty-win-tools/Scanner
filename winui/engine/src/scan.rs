extern crate self as pulse_ui;

use std::sync::Mutex;

#[path = r"..\..\..\src\document.rs"]
pub mod document;
#[path = r"..\..\..\src\export.rs"]
pub mod export;
#[path = r"..\..\..\src\native.rs"]
pub mod native;
#[path = r"..\..\..\src\process.rs"]
pub mod process;

// Keep only the latest frame or progress report, independent of the UI thread.
pub struct Latest<T>(Mutex<Option<T>>);

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T> Latest<T> {
    pub fn post(&self, value: T) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
    }

    pub fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

pub mod worker {
    use super::Latest;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    pub struct Control {
        cancel: AtomicBool,
        pub status: Latest<String>,
    }

    impl Control {
        pub fn cancelled(&self) -> bool {
            self.cancel.load(Ordering::Relaxed)
        }

        pub fn stop(&self) {
            self.cancel.store(true, Ordering::Relaxed);
        }

        pub fn post(&self, message: impl Into<String>) {
            self.status.post(message.into());
        }
    }
}
