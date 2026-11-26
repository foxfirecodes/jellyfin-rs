use anyhow::Result;
use eframe::egui;
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub struct Job<T>(pub Receiver<Result<T>>);

impl<T: Send + 'static> Job<T> {
    pub fn start(ctx: &egui::Context, work: impl FnOnce() -> Result<T> + Send + 'static) -> Self {
        let ctx = ctx.clone();
        let (send, recv) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(work());
            ctx.request_repaint();
        });
        Self(recv)
    }

    pub fn take(&self) -> Option<Result<T>> {
        match self.0.try_recv() {
            Ok(value) => Some(value),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(
                "The background task ended unexpectedly"
            ))),
        }
    }
}
