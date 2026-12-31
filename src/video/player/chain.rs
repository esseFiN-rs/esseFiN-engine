//! Where mpv draws by itself: with its own Direct3D 11 output into a swap chain that belongs to no
//! window. The program hangs that into its window, under the controls, and the system puts the two
//! together. This is how it goes on Windows; elsewhere the program draws, with a
//! [`Screen`](super::Screen).

use mpv::{Mpv, Node};

use crate::video::core::config::Opts;

/// Until the window has a size.
const FIRST: (i32, i32) = (1920, 1080);

fn size(width: i32, height: i32) -> String {
    format!("{}x{}", width.max(1), height.max(1))
}

/// What mpv starts with for it.
pub(super) fn options() -> Opts {
    let size = size(FIRST.0, FIRST.1);
    [
        ("gpu-api", "d3d11"),
        ("gpu-context", "d3d11"),
        ("d3d11-output-mode", "composition"),
        ("d3d11-composition-size", &size),
        // The program's window is over it and takes what the mouse does.
        ("input-cursor", "no"),
        ("cursor-autohide", "no"),
        // The swap chain has no display that could tell mpv what it shows: mpv makes ordinary
        // colours of HDR.
        ("target-colorspace-hint", "no"),
        ("vo", "gpu-next"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .into()
}

/// mpv's own output. It is there while a video is open, and another one after a change of the
/// output: whoever shows it looks again from time to time.
pub struct Chain {
    mpv: Mpv,
}

impl Chain {
    pub(super) fn new(mpv: Mpv) -> Self {
        Self { mpv }
    }

    /// How large the picture is to be, in pixels of the screen. With mpv's next frame it is.
    pub fn resize(&self, width: i32, height: i32) {
        if let Err(e) = self.mpv.set_property_string("d3d11-composition-size", &size(width, height)) {
            log::debug!("video: mpv keeps the size of its picture: {e}");
        }
    }

    /// Where mpv's `IDXGISwapChain1` lies at this moment. It is mpv's: to keep it, take a reference
    /// at once. None: no video is open, or mpv draws in another way.
    pub fn address(&self) -> Option<usize> {
        self.mpv.get_property("display-swapchain").ok().and_then(|n| address(&n))
    }
}

fn address(told: &Node) -> Option<usize> {
    match told {
        Node::Int(at) => usize::try_from(*at).ok().filter(|at| *at != 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpv_draws_into_a_chain_of_its_own() {
        let o = options();
        let get = |name: &str| o.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str());
        assert_eq!((get("gpu-context"), get("d3d11-output-mode"), get("d3d11-composition-size")), (Some("d3d11"), Some("composition"), Some("1920x1080")));
        // (Setting it makes the output, which has to find the others.)
        assert_eq!(o.last().map(|(n, v)| (n.as_str(), v.as_str())), Some(("vo", "gpu-next")));
        assert_eq!([size(1280, 692), size(0, -3)], ["1280x692", "1x1"]);
    }

    #[test]
    fn where_it_lies() {
        assert_eq!(address(&Node::Int(0x7ff6_1234_5678)), Some(0x7ff6_1234_5678));
        assert_eq!([Node::Int(0), Node::Int(-1), Node::None].iter().filter_map(address).count(), 0);
    }
}
