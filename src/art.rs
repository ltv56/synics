//! The song's picture, and what the timing window makes of it. No Win32 here.

/// A small decoded picture, four bytes per pixel in blue, green, red, alpha order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Art {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Art {
    /// `n` by `n` patches of average colour; stretched over a window they read as a blur.
    pub fn patches(&self, n: u32) -> Art {
        let n = n.max(1);
        let mut pixels = Vec::with_capacity((n * n * 4) as usize);
        for row in 0..n {
            for column in 0..n {
                let (x, w) = span(column, n, self.width);
                let (y, h) = span(row, n, self.height);
                pixels.extend_from_slice(&self.mean(x, y, w, h));
            }
        }
        Art {
            width: n,
            height: n,
            pixels,
        }
    }

    /// Mean of a block of pixels; opaque black where the data does not reach.
    fn mean(&self, x: u32, y: u32, w: u32, h: u32) -> [u8; 4] {
        let mut sum = [0u64; 3];
        let mut count = 0u64;
        for row in y..y.saturating_add(h) {
            for column in x..x.saturating_add(w) {
                let at = (row as usize * self.width as usize + column as usize) * 4;
                let Some(pixel) = self.pixels.get(at..at + 4) else {
                    continue;
                };
                for (total, value) in sum.iter_mut().zip(pixel) {
                    *total += u64::from(*value);
                }
                count += 1;
            }
        }
        let [b, g, r] = sum.map(|total| (total / count.max(1)) as u8);
        [b, g, r, 255]
    }

    /// Red, green and blue averaged over the whole picture.
    pub fn average(&self) -> (u8, u8, u8) {
        let [b, g, r, _] = self.mean(0, 0, self.width, self.height);
        (r, g, b)
    }

    /// The centred part (left, top, right, bottom) that fills a box of this shape.
    pub fn cover(&self, width: f32, height: f32) -> (f32, f32, f32, f32) {
        let (w, h) = (self.width as f32, self.height as f32);
        if width <= 0.0 || height <= 0.0 || w <= 0.0 || h <= 0.0 {
            return (0.0, 0.0, w, h);
        }
        let scale = (width / w).max(height / h);
        let (keep_w, keep_h) = (width / scale, height / scale);
        let (left, top) = ((w - keep_w) / 2.0, (h - keep_h) / 2.0);
        (left, top, left + keep_w, top + keep_h)
    }
}

/// The size to decode a picture at so its longer side is at most `max`. `None` for an empty one.
pub fn fit(width: u32, height: u32, max: u32) -> Option<(u32, u32)> {
    let longer = width.max(height);
    if width == 0 || height == 0 {
        return None;
    }
    if longer <= max {
        return Some((width, height));
    }
    let side = |len: u32| (u64::from(len) * u64::from(max) / u64::from(longer)).max(1) as u32;
    Some((side(width), side(height)))
}

/// Where patch `i` of `n` starts along a side of `len` pixels, and how wide it is.
fn span(i: u32, n: u32, len: u32) -> (u32, u32) {
    let edge = |i: u32| (u64::from(i) * u64::from(len) / u64::from(n)) as u32;
    let start = edge(i);
    (start, (edge(i + 1) - start).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    // left half red, right half green
    fn two_tone(width: u32, height: u32) -> Art {
        let mut pixels = Vec::new();
        for _ in 0..height {
            for x in 0..width {
                let bgra = if x < width / 2 {
                    [0, 0, 200, 255]
                } else {
                    [0, 100, 0, 255]
                };
                pixels.extend_from_slice(&bgra);
            }
        }
        Art {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn patches_average_their_part_of_the_picture() {
        let p = two_tone(8, 4).patches(2);
        assert_eq!((p.width, p.height, p.pixels.len()), (2, 2, 16));
        assert_eq!(&p.pixels[..8], &[0, 0, 200, 255, 0, 100, 0, 255]);
        // fewer pixels than patches still fills every patch
        let small = two_tone(2, 1).patches(4);
        assert_eq!(small.pixels.len(), 64);
        assert_eq!(&small.pixels[..4], &[0, 0, 200, 255]);
    }

    #[test]
    fn fit_shrinks_the_longer_side_and_never_grows() {
        assert_eq!(fit(150, 83, 192), Some((150, 83)));
        assert_eq!(fit(1000, 500, 192), Some((192, 96)));
        assert_eq!(fit(300, 900, 192), Some((64, 192)));
        // a sliver keeps at least one pixel
        assert_eq!(fit(10_000, 1, 192), Some((192, 1)));
        assert_eq!(fit(0, 10, 192), None);
    }

    #[test]
    fn average_is_red_green_blue() {
        assert_eq!(two_tone(8, 4).average(), (100, 50, 0));
    }

    #[test]
    fn a_broken_picture_gives_black_instead_of_failing() {
        let broken = Art {
            width: 4,
            height: 4,
            pixels: vec![1, 2, 3],
        };
        assert_eq!(broken.average(), (0, 0, 0));
        assert_eq!(broken.patches(2).pixels.len(), 16);
    }

    #[test]
    fn cover_cuts_the_longer_side_evenly() {
        let art = two_tone(100, 100);
        assert_eq!(art.cover(64.0, 32.0), (0.0, 25.0, 100.0, 75.0));
        assert_eq!(art.cover(32.0, 64.0), (25.0, 0.0, 75.0, 100.0));
        assert_eq!(art.cover(0.0, 0.0), (0.0, 0.0, 100.0, 100.0));
    }
}
