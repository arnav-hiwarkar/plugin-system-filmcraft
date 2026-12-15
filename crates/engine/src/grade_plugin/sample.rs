const RAMPS: [[u8; 3]; 8] = [[255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [0, 255, 255], [255, 0, 255], [255, 255, 0], [255, 176, 128]];
const RAMP_HEIGHT: usize = 8;
pub(super) const SIZE: [usize; 2] = [256, RAMPS.len() * RAMP_HEIGHT];

#[derive(Clone, Copy)]
pub enum SampleBackend {
    Cpu,
    Gpu,
}

pub struct SdrSample {
    pub size: [usize; 2],
    pub original: Vec<[u8; 4]>,
    pub proposed: Vec<u8>,
    pub backend: SampleBackend,
}

pub(super) fn render(
    cpu: impl Fn([u8; 4]) -> [u8; 4],
    accelerate: impl FnOnce(&[[u8; 4]], &dyn Fn() -> bool) -> Option<Vec<u8>>,
    stop: &dyn Fn() -> bool,
) -> Result<SdrSample, &'static str> {
    let [w, h] = SIZE;
    let mut original = Vec::with_capacity(w * h);
    for y in 0..h {
        if stop() {
            return Err("Preview cancelled.");
        }
        let ramp = RAMPS[y / RAMP_HEIGHT];
        original.extend((0..w).map(|x| {
            let [r, g, b] = ramp.map(|v| ((u16::from(v) * x as u16 + 127) / 255) as u8);
            [r, g, b, 255]
        }));
    }
    let gpu = accelerate(&original, stop).filter(|pixels| pixels.len() == w * h * 4);
    if stop() {
        return Err("Preview cancelled.");
    }
    let (proposed, backend) = if let Some(proposed) = gpu {
        (proposed, SampleBackend::Gpu)
    } else {
        let mut proposed = Vec::with_capacity(w * h * 4);
        for row in original.chunks_exact(w) {
            if stop() {
                return Err("Preview cancelled.");
            }
            proposed.extend(row.iter().copied().flat_map(&cpu));
        }
        (proposed, SampleBackend::Cpu)
    };
    Ok(SdrSample { size: SIZE, original, proposed, backend })
}
