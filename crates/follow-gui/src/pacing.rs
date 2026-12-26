//! Fewer frames when OpenGL is drawn by the CPU.
//!
//! With no GPU, Mesa's software renderer redraws the whole window for each
//! frame, and moving the mouse over the window asks for a frame per event: over
//! 140 a second, and four cores' worth. GPUs are left to vsync.

use std::time::{Duration, Instant};

/// Frames a second, at most, with a software renderer.
const CALM_FPS: u64 = 30;
/// While a button's held, so drags and drawing keep up with the mouse.
const DRAG_FPS: u64 = 60;

/// Whether OpenGL's `GL_RENDERER` names a renderer that runs on the CPU.
pub fn is_software(renderer: &str) -> bool {
    let r = renderer.to_ascii_lowercase();
    [
        "llvmpipe",
        "softpipe",
        "swrast",
        "software rasterizer",
        "swiftshader",
        "gdi generic",
        "basic render driver",
        "lavapipe",
    ]
    .iter()
    .any(|name| r.contains(name))
}

pub struct Pacer {
    last: Option<Instant>,
}

impl Pacer {
    pub fn new() -> Self {
        Self { last: None }
    }

    /// Sleeps until the next frame is due. Input that arrives meanwhile waits in
    /// the system's queue and is all handled by that frame.
    pub fn wait(&mut self, dragging: bool) {
        let fps = if dragging { DRAG_FPS } else { CALM_FPS };
        if let Some(last) = self.last {
            let gap = Duration::from_micros(1_000_000 / fps);
            std::thread::sleep(gap.saturating_sub(last.elapsed()));
        }
        self.last = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_renderers_are_recognised() {
        for r in [
            "llvmpipe (LLVM 17.0.6, 256 bits)",
            "softpipe",
            "Software Rasterizer",
            "SwiftShader Device (Subzero)",
            "GDI Generic",
            "Microsoft Basic Render Driver",
            "Mesa Offscreen / swrast",
        ] {
            assert!(is_software(r), "{r}");
        }
        for r in [
            "NVIDIA GeForce RTX 3060/PCIe/SSE2",
            "AMD Radeon RX 6600 (radeonsi, navi23, LLVM 17.0.6)",
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)",
            "Apple M1",
            "",
        ] {
            assert!(!is_software(r), "{r}");
        }
    }

    #[test]
    fn frames_are_spaced_out() {
        let mut pacer = Pacer::new();
        pacer.wait(false);
        let start = Instant::now();
        pacer.wait(false);
        pacer.wait(true);
        // One calm gap and one drag gap, less what they overlap by.
        assert!(start.elapsed() >= Duration::from_millis(33 + 16));
    }
}
