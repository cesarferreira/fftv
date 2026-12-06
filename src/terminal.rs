use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crossterm::terminal::{self, WindowSize};
use std::io::{self, BufWriter, StdoutLock, Write};

pub struct Viewport(WindowSize);

impl Viewport {
    pub fn current() -> Self {
        let size = terminal::window_size()
            .ok()
            .filter(|size| size.rows > 0 && size.columns > 0);
        Self(size.unwrap_or_else(|| {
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
        }))
    }

    pub fn decode_size(&self, max_width: u16, max_height: u16) -> (u16, u16) {
        let size = &self.0;
        let width = if size.width == 0 {
            size.columns.saturating_mul(8)
        } else {
            size.width
        };
        let height = if size.height == 0 {
            size.rows.saturating_mul(16)
        } else {
            size.height
        };
        (width.min(max_width), height.min(max_height))
    }

    fn fit(&self, width: u32, height: u32) -> Placement {
        let size = &self.0;
        let (pixel_width, pixel_height) = self.decode_size(u16::MAX, u16::MAX);
        let (cols, rows) = (f64::from(size.columns), f64::from(size.rows));
        let (w, h) = (f64::from(width), f64::from(height));
        let (pw, ph) = (f64::from(pixel_width), f64::from(pixel_height));
        let scale = (pw / w).min(ph / h);
        let columns = (w * scale * cols / pw).round().clamp(1.0, cols) as u16;
        let rows = (h * scale * rows / ph).round().clamp(1.0, rows) as u16;
        Placement {
            column: (size.columns - columns) / 2 + 1,
            row: (size.rows - rows) / 2 + 1,
            columns,
            rows,
        }
    }
}

struct Placement {
    column: u16,
    row: u16,
    columns: u16,
    rows: u16,
}

pub struct Screen {
    output: BufWriter<StdoutLock<'static>>,
    image_id: u32,
}

impl Screen {
    pub fn open() -> io::Result<Self> {
        let mut screen = Self {
            output: BufWriter::with_capacity(64 * 1024, io::stdout().lock()),
            image_id: std::process::id().max(1),
        };
        screen.output.write_all(b"\x1b[?1049h\x1b[?25l\x1b[2J")?;
        screen.output.flush()?;
        Ok(screen)
    }

    pub fn frame(&mut self, png: &[u8]) -> io::Result<()> {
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

        let placement = Viewport::current().fit(width, height);
        write_frame(&mut self.output, self.image_id, &placement, png)?;
        self.output.flush()
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = write!(
            self.output,
            "\x1b_Ga=d,d=I,i={},q=2;\x1b\\\x1b[?1049l\x1b[?25h",
            self.image_id
        );
        let _ = self.output.flush();
    }
}

fn write_frame(
    output: &mut impl Write,
    image_id: u32,
    area: &Placement,
    png: &[u8],
) -> io::Result<()> {
    write!(output, "\x1b[{};{}H", area.row, area.column)?;
    // Encoding 3,072 bytes produces the protocol's maximum 4,096-byte payload.
    let mut encoded = [0; 4096];
    let mut chunks = png.chunks(3072).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(
                output,
                "\x1b_Ga=T,f=100,i={image_id},q=2,C=1,c={},r={},m={more};",
                area.columns, area.rows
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
        let area = Placement {
            column: 2,
            row: 3,
            columns: 32,
            rows: 9,
        };
        write_frame(&mut output, 7, &area, &png)?;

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
}
