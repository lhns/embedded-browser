//! A box filter that shrinks an image by an integer divisor as its rows arrive, for PNG, GIF
//! and WebP decodes over the pixel cap or the ledger (roadmap `eng-image-png-gif-scaled`,
//! ADR 0031). It holds the output and one row of sums, never the source image.

/// The output size of `width` x `height` at 1/`div`, rounded up (as JPEG's DCT scaling does).
pub(crate) fn scaled(width: u32, height: u32, div: u32) -> (u32, u32) {
    (width.div_ceil(div), height.div_ceil(div))
}

/// Shrinks a `width` x `height` RGBA8 image by `div` on both axes, rounding the output size up
/// as JPEG's DCT scaling does: each output pixel averages a `div` x `div` cell (fewer pixels at
/// the right and bottom edges). Colours are weighted by alpha, so transparent pixels do not
/// darken the edges of what they surround.
pub(crate) struct Shrink {
    width: usize,
    height: usize,
    div: usize,
    /// Per output column: alpha-weighted red, green and blue, and alpha.
    sums: Vec<[u32; 4]>,
    /// Source rows taken so far.
    row: usize,
    out: Vec<u8>,
}

impl Shrink {
    /// Allocates the output and the sums, or fails without aborting when the heap cannot give
    /// them (the caller shows the placeholder).
    pub fn new(width: u32, height: u32, div: u32) -> Result<Self, String> {
        let (ow, oh) = scaled(width, height, div);
        let (ow, oh) = (ow as usize, oh as usize);
        let no_memory = |_| format!("no memory for {ow} x {oh} pixels");
        let mut out = Vec::new();
        // Exact: Blitz holds the buffer for the page's life.
        let len = ow
            .checked_mul(oh)
            .and_then(|n| n.checked_mul(4))
            .ok_or("too large")?;
        out.try_reserve_exact(len).map_err(no_memory)?;
        let mut sums = Vec::new();
        sums.try_reserve_exact(ow).map_err(no_memory)?;
        sums.resize(ow, [0; 4]);
        Ok(Shrink {
            width: width as usize,
            height: height as usize,
            div: div as usize,
            sums,
            row: 0,
            out,
        })
    }

    /// The output size.
    pub fn size(&self) -> (u32, u32) {
        scaled(self.width as u32, self.height as u32, self.div as u32)
    }

    /// Adds the next source row, whose pixel `x` is `pixel(x)`. Rows past the height are
    /// dropped.
    pub fn push(&mut self, pixel: impl Fn(usize) -> [u8; 4]) {
        if self.row >= self.height {
            return;
        }
        if self.div == 1 {
            // Full size: a copy, transparent pixels' colour included.
            for x in 0..self.width {
                self.out.extend_from_slice(&pixel(x));
            }
            self.row += 1;
            return;
        }
        for (cell, sum) in self.sums.iter_mut().enumerate() {
            let x0 = cell * self.div;
            for x in x0..(x0 + self.div).min(self.width) {
                let [r, g, b, a] = pixel(x).map(u32::from);
                sum[0] += r * a;
                sum[1] += g * a;
                sum[2] += b * a;
                sum[3] += a;
            }
        }
        self.row += 1;
        if self.row.is_multiple_of(self.div) || self.row == self.height {
            self.emit();
        }
    }

    /// Writes one output row from the sums and clears them.
    fn emit(&mut self) {
        let rows = (self.row - 1) % self.div + 1;
        for (cell, sum) in self.sums.iter_mut().enumerate() {
            let cols = (self.width - cell * self.div).min(self.div);
            let n = (rows * cols) as u32;
            let a = sum[3];
            let px = if a == 0 {
                [0; 4]
            } else {
                let c = |s: u32| ((s + a / 2) / a) as u8;
                [c(sum[0]), c(sum[1]), c(sum[2]), ((a + n / 2) / n) as u8]
            };
            self.out.extend_from_slice(&px);
            *sum = [0; 4];
        }
    }

    /// The output, once every source row has been pushed.
    pub fn finish(self) -> Result<((u32, u32), Vec<u8>), String> {
        if self.row < self.height {
            return Err(format!("{} of {} rows", self.row, self.height));
        }
        Ok((self.size(), self.out))
    }
}
