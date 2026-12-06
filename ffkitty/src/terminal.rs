use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crossterm::terminal::{self, WindowSize};
use std::io::{self, Write};

/// A rectangle of terminal cells, zero-based like ratatui's `Rect`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// The terminal's size in cells and pixels.
#[derive(Clone, Copy)]
pub struct Window {
    pub columns: u16,
    pub rows: u16,
    cell_width: f64,
    cell_height: f64,
}

impl Window {
    pub fn current() -> Self {
        let size = terminal::window_size()
            .ok()
            .filter(|size| size.rows > 0 && size.columns > 0)
            .unwrap_or_else(|| {
                let (columns, rows) = terminal::size()
                    .ok()
                    .filter(|&(columns, rows)| columns > 0 && rows > 0)
                    .unwrap_or((80, 24));
                WindowSize {
                    rows,
                    columns,
                    width: 0,
                    height: 0,
                }
            });
        let per_cell = |pixels: u16, cells: u16, fallback: f64| {
            if pixels == 0 {
                fallback
            } else {
                f64::from(pixels) / f64::from(cells)
            }
        };
        Self {
            columns: size.columns,
            rows: size.rows,
            cell_width: per_cell(size.width, size.columns, 8.0),
            cell_height: per_cell(size.height, size.rows, 16.0),
        }
    }

    /// The whole window as an [`Area`].
    pub fn area(&self) -> Area {
        Area {
            x: 0,
            y: 0,
            width: self.columns,
            height: self.rows,
        }
    }

    /// The window's pixel size, capped, which is the most worth decoding.
    pub fn decode_size(&self, max_width: u16, max_height: u16) -> (u16, u16) {
        let width = (f64::from(self.columns) * self.cell_width) as u16;
        let height = (f64::from(self.rows) * self.cell_height) as u16;
        (width.clamp(1, max_width), height.clamp(1, max_height))
    }

    /// Where an image of `width`×`height` pixels sits when scaled to fit
    /// `area` and centered in it.
    fn fit(&self, area: Area, width: u32, height: u32) -> Area {
        let (w, h) = (f64::from(width), f64::from(height));
        let area_width = f64::from(area.width) * self.cell_width;
        let area_height = f64::from(area.height) * self.cell_height;
        let scale = (area_width / w).min(area_height / h);
        let columns = (w * scale / self.cell_width)
            .round()
            .clamp(1.0, f64::from(area.width.max(1))) as u16;
        let rows = (h * scale / self.cell_height)
            .round()
            .clamp(1.0, f64::from(area.height.max(1))) as u16;
        Area {
            x: area.x + (area.width.saturating_sub(columns)) / 2,
            y: area.y + (area.height.saturating_sub(rows)) / 2,
            width: columns,
            height: rows,
        }
    }
}

/// The cells a PNG covers when scaled to fit `area`, anchored at its
/// top-left corner instead of centered. `None` if `png` is not a PNG.
pub fn image_cells(png: &[u8], area: Area) -> Option<Area> {
    let (width, height) = png_size(png).ok()?;
    let fitted = Window::current().fit(area, width, height);
    Some(Area {
        x: area.x,
        y: area.y,
        width: fitted.width,
        height: fitted.height,
    })
}

/// Draws a PNG frame scaled to fit `area`, replacing any earlier image with
/// the same `image_id`. The escape sequence is written in one call so it is
/// never interleaved with other output.
pub fn draw_image(
    output: &mut impl Write,
    image_id: u32,
    area: Area,
    png: &[u8],
) -> io::Result<()> {
    let (width, height) = png_size(png)?;
    let placement = Window::current().fit(area, width, height);
    let mut buffer = Vec::with_capacity(png.len() * 4 / 3 + 1024);
    write_frame(&mut buffer, image_id, placement, png)?;
    output.write_all(&buffer)?;
    output.flush()
}

/// Removes the image with `image_id` from the screen.
pub fn clear_image(output: &mut impl Write, image_id: u32) -> io::Result<()> {
    write!(output, "\x1b_Ga=d,d=I,i={image_id},q=2;\x1b\\")?;
    output.flush()
}

fn png_size(png: &[u8]) -> io::Result<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid PNG video frame",
        ));
    }
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    if width == 0 || height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty PNG video frame",
        ));
    }
    Ok((width, height))
}

fn write_frame(output: &mut impl Write, image_id: u32, area: Area, png: &[u8]) -> io::Result<()> {
    write!(output, "\x1b[{};{}H", area.y + 1, area.x + 1)?;
    // Encoding 3,072 bytes produces the protocol's maximum 4,096-byte payload.
    let mut encoded = [0; 4096];
    let mut chunks = png.chunks(3072).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            // q=2 suppresses replies, which would otherwise arrive as input.
            write!(
                output,
                "\x1b_Ga=T,f=100,i={image_id},q=2,C=1,c={},r={},m={more};",
                area.width, area.height
            )?;
            first = false;
        } else {
            write!(output, "\x1b_Gm={more};")?;
        }
        let count = STANDARD
            .encode_slice(chunk, &mut encoded)
            .map_err(io::Error::other)?;
        output.write_all(&encoded[..count])?;
        output.write_all(b"\x1b\\")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_frame_into_protocol_sized_chunks() -> io::Result<()> {
        let png = vec![0x81; 3073];
        let mut output = Vec::new();
        let area = Area {
            x: 1,
            y: 2,
            width: 32,
            height: 9,
        };
        write_frame(&mut output, 7, area, &png)?;

        let rendered = std::str::from_utf8(&output)
            .unwrap()
            .strip_prefix("\x1b[3;2H")
            .unwrap();
        let mut chunks = rendered.split("\x1b\\");
        let (control, payload) = chunks.next().unwrap().split_once(';').unwrap();
        assert_eq!(control, "\x1b_Ga=T,f=100,i=7,q=2,C=1,c=32,r=9,m=1");
        assert_eq!(payload.len(), 4096);
        assert_eq!(STANDARD.decode(payload).unwrap(), png[..3072]);

        let (control, payload) = chunks.next().unwrap().split_once(';').unwrap();
        assert_eq!(control, "\x1b_Gm=0");
        assert_eq!(STANDARD.decode(payload).unwrap(), png[3072..]);
        assert_eq!(chunks.next(), Some(""));
        Ok(())
    }

    #[test]
    fn fits_and_centers_an_image_inside_an_area() {
        let window = Window {
            columns: 100,
            rows: 40,
            cell_width: 10.0,
            cell_height: 20.0,
        };
        // A 16:9 frame in a 60×20 pane (600×400 px) is width-bound: 17 rows.
        let pane = Area {
            x: 40,
            y: 3,
            width: 60,
            height: 20,
        };
        assert_eq!(
            window.fit(pane, 1280, 720),
            Area {
                x: 40,
                y: 4,
                width: 60,
                height: 17
            }
        );
        // In the full window (1000×800 px) it is width-bound again.
        assert_eq!(
            window.fit(window.area(), 1280, 720),
            Area {
                x: 0,
                y: 6,
                width: 100,
                height: 28
            }
        );
    }
}
