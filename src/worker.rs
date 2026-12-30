use anyhow::{Result, anyhow};
use pulse_ui::{Latest, egui::Context};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

pub struct Control {
    cancel: AtomicBool,
    status: Arc<Latest<String>>,
}

impl Control {
    pub fn new(ctx: &Context) -> Self {
        Self {
            cancel: AtomicBool::new(false),
            status: Latest::new(ctx),
        }
    }
    pub fn post(&self, message: impl Into<String>) {
        self.status.post(message.into());
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct Task<T> {
    pub control: Arc<Control>,
    receiver: mpsc::Receiver<Result<T>>,
    pub label: String,
}

impl<T: Send + 'static> Task<T> {
    pub fn start(
        ctx: &Context,
        label: &str,
        work: impl FnOnce(&Control) -> Result<T> + Send + 'static,
    ) -> Result<Self> {
        let control = Arc::new(Control::new(ctx));
        let other = control.clone();
        let (tx, receiver) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("Scanner worker".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&other)))
                        .unwrap_or_else(|_| {
                            Err(anyhow!(
                                "Processing stopped unexpectedly. Try another input."
                            ))
                        });
                let _ = tx.send(result);
                ctx.request_repaint();
            })?;
        Ok(Self {
            control,
            receiver,
            label: label.into(),
        })
    }
    pub fn poll(&mut self) -> Option<Result<T>> {
        if let Some(message) = self.control.status.take() {
            self.label = message;
        }
        match self.receiver.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow!("Background operation interrupted")))
            }
        }
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.control.stop();
    }
}
