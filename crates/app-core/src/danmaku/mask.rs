use std::time::Duration;

type DecodeSegment = dyn Fn(usize, u64, Option<u64>) -> Option<Segment> + Send + Sync;

pub struct Track {
    starts: Vec<u64>,
    decode: Box<DecodeSegment>,
}

impl Track {
    pub fn new(
        starts: Vec<u64>,
        decode: impl Fn(usize, u64, Option<u64>) -> Option<Segment> + Send + Sync + 'static,
    ) -> Self {
        Self { starts, decode: Box::new(decode) }
    }

    pub fn segments_near(&self, position: Duration) -> [Option<usize>; 2] {
        let position = position.as_millis();
        let next = self.starts.partition_point(|start| u128::from(*start) <= position);
        [next.checked_sub(1), self.starts.get(next).map(|_| next)]
    }

    pub fn segment(&self, index: usize) -> Option<Segment> {
        let start = *self.starts.get(index)?;
        let next = self.starts.get(index + 1).copied();
        (self.decode)(index, start, next)
    }
}

pub struct Segment {
    frames: Box<[Frame]>,
    end: u64,
}

pub struct Frame {
    pub position: u64,
    pub coverage: Coverage,
}

impl Segment {
    pub fn new(frames: Vec<Frame>, end: u64) -> Self {
        Self { frames: frames.into_boxed_slice(), end }
    }

    pub fn at(&self, position: Duration) -> Option<&Coverage> {
        let position = u64::try_from(position.as_millis()).ok()?;
        if position >= self.end {
            return None;
        }
        let next = self.frames.partition_point(|frame| frame.position <= position);
        Some(&self.frames.get(next.checked_sub(1)?)?.coverage)
    }
}

pub struct Coverage([u128; Self::HEIGHT]);

impl Coverage {
    pub const WIDTH: usize = 96;
    pub const HEIGHT: usize = 64;

    pub fn from_rows(rows: [u128; Self::HEIGHT]) -> Self {
        Self(rows)
    }

    pub fn overlaps(&self, [left, top, right, bottom]: [f32; 4]) -> bool {
        let x = |value: f32| value.clamp(0., 1.) * Self::WIDTH as f32;
        let y = |value: f32| value.clamp(0., 1.) * Self::HEIGHT as f32;
        if right <= 0. || bottom <= 0. || left >= 1. || top >= 1. || left >= right || top >= bottom {
            return false;
        }
        let columns =
            ((1_u128 << x(right).ceil() as usize) - 1) ^ ((1_u128 << x(left).floor() as usize) - 1);
        self.0[y(top).floor() as usize..y(bottom).ceil() as usize]
            .iter()
            .any(|row| row & columns != 0)
    }
}
