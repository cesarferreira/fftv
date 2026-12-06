//! Play video in terminals that support the Kitty graphics protocol.
//!
//! [`Player`] decodes with FFmpeg, plays audio on the default output device,
//! and hands out each frame when the audio clock reaches it. The caller
//! drives it with [`Player::poll`] and draws frames with [`draw_image`], so
//! it can share the screen and keyboard with its own interface.

mod audio;
mod media;
mod player;
mod terminal;

pub use player::{Input, Options, Player, Poll};
pub use terminal::{Area, Window, clear_image, draw_image, image_cells};
