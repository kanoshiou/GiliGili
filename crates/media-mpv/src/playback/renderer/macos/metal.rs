use std::{
    cell::Cell,
    ptr::{self, NonNull},
    sync::Arc,
};

use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_core_foundation::{Type, CFBoolean, CFDictionary, CFNumber, CFRetained, CFType};
use objc2_core_video::*;
use objc2_foundation::NSString;
use objc2_metal::*;
use video_frame::{
    ImportFeedback,
    macos::{Frame, Planes, Yuv},
};

use crate::playback::wake::Wake;

type Object<T> = Retained<ProtocolObject<T>>;
type Texture = Object<dyn MTLTexture>;
type Pipeline = Object<dyn MTLComputePipelineState>;
type Encoder = ProtocolObject<dyn MTLComputeCommandEncoder>;

pub(super) struct Submission {
    command: Object<dyn MTLCommandBuffer>,
    pub(super) frame: Arc<Frame>,
}

impl Submission {
    pub(super) fn complete(&self) -> Result<bool, String> {
        match self.command.status() {
            MTLCommandBufferStatus::Completed => Ok(true),
            MTLCommandBufferStatus::Error => Err("Metal 视频指令执行失败".into()),
            _ => Ok(false),
        }
    }
}

pub(super) enum Filter {
    Mirror,
    Spatial([u32; 2]),
    Anime4k { quality: bool },
    Apple(Arc<Frame>),
}

pub(super) struct Metal {
    queue: Object<dyn MTLCommandQueue>,
    library: Object<dyn MTLLibrary>,
    mirror: Pipeline,
    spatial: Option<Pipeline>,
    restore: Option<Pipeline>,
    network: Option<Network>,
    pool: Option<Pool>,
}

fn pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    name: &str,
) -> Result<Pipeline, String> {
    let function = library
        .newFunctionWithName(&NSString::from_str(name))
        .ok_or_else(|| format!("Metal 找不到 {name}"))?;
    device
        .newComputePipelineStateWithFunction_error(&function)
        .map_err(|e| e.to_string())
}

impl Metal {
    pub(super) fn new() -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("Metal 设备不可用")?;
        let queue = device.newCommandQueue().ok_or("Metal 指令队列不可用")?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(include_str!("video.metal")), None)
            .map_err(|e| e.to_string())?;
        let mirror = pipeline(&device, &library, "mirror")?;
        Ok(Self {
            queue,
            library,
            mirror,
            spatial: None,
            restore: None,
            network: None,
            pool: None,
        })
    }

    pub(super) fn trim(&mut self) {
        self.network = None;
        self.pool = None;
    }

    pub(super) fn submit(
        &mut self,
        input: Arc<Frame>,
        filter: Filter,
        mirrored: bool,
        feedback: Arc<ImportFeedback>,
        wake: Arc<Wake>,
    ) -> Result<Option<Submission>, String> {
        let size = input.size();
        let output_size = match &filter {
            Filter::Mirror => size,
            Filter::Apple(scaled) => scaled.size(),
            Filter::Anime4k { .. } => size.map(|x| x * 2),
            Filter::Spatial(target) => {
                let [w, h] = super::super::fit(size, *target);
                [w.min(size[0] * 2), h.min(size[1] * 2)].map(|v| v.next_multiple_of(2))
            }
        };
        let format = CVPixelBufferGetPixelFormatType(input.image_buffer());
        let pool = match &self.pool {
            Some(pool) if pool.size == output_size && pool.format == format => pool,
            _ => self.pool.insert(Pool::new(output_size, format)?),
        };
        let Some(buffer) = pool.allocate()? else {
            return Ok(None);
        };
        let mut yuv = input.yuv().ok_or("Metal 缺少 YUV 参数")?;
        let device = self.queue.device();
        let src = planes(&device, input.image_buffer(), yuv.planes, MTLTextureUsage::ShaderRead)?;
        let dst = planes(&device, &buffer, yuv.planes, MTLTextureUsage::ShaderWrite)?;
        if !matches!(filter, Filter::Anime4k { .. }) {
            self.network = None;
        }
        let command = self.queue.commandBuffer().ok_or("Metal 指令缓冲区不可用")?;
        let encode = |work: &dyn Fn(&Encoder)| -> Result<(), String> {
            let encoder = command.computeCommandEncoder().ok_or("Metal 计算编码器不可用")?;
            work(&encoder);
            encoder.endEncoding();
            Ok(())
        };
        let [x, y] = yuv.color.chroma_offset;
        let params = [x, y, f32::from(mirrored), 0.];
        match &filter {
            Filter::Anime4k { quality } => {
                if self
                    .network
                    .as_ref()
                    .is_none_or(|network| network.quality != *quality || network.size != size)
                {
                    self.network = None;
                    self.network = Some(Network::new(&device, &self.library, *quality, size)?);
                }
                let network = self.network.as_ref().ok_or("Anime4K 不可用")?;
                encode(&|encoder| network.encode(encoder, &src, &dst, yuv, mirrored))?;
            }
            Filter::Spatial(_) => {
                let spatial = match &self.spatial {
                    Some(p) => p,
                    None => self.spatial.insert(pipeline(&device, &self.library, "spatial")?),
                };
                encode(&|encoder| {
                    constants(encoder, 0, &params);
                    dispatch(encoder, spatial, &[&src[0], &src[1], &dst[1]], &dst[0]);
                })?;
            }
            Filter::Apple(scaled) => {
                let restore = match &self.restore {
                    Some(p) => p,
                    None => self.restore.insert(pipeline(&device, &self.library, "restore_color")?),
                };
                let enhanced =
                    plane(&device, scaled.image_buffer(), yuv.planes, MTLTextureUsage::ShaderRead, 0)?;
                encode(&|encoder| {
                    constants(encoder, 0, &params);
                    dispatch(encoder, restore, &[&src[0], &src[1], &enhanced, &dst[1]], &dst[0]);
                })?;
            }
            Filter::Mirror => {
                encode(&|encoder| {
                    for (input, output) in src.iter().zip(&dst) {
                        dispatch(encoder, &self.mirror, &[input], output);
                    }
                })?;
            }
        }
        if matches!(filter, Filter::Mirror) {
            yuv.color.chroma_offset[0] *= -1.;
        } else {
            yuv.color.chroma_offset = [0.; 2];
        }
        let frame = Arc::new(
            Frame::new_yuv(buffer, yuv.color, yuv.pts, yuv.generation, feedback)
                .ok_or("Metal 输出格式无效")?,
        );
        let resources = Cell::new(Some((input, filter, frame.clone())));
        let completed = RcBlock::new(move |_: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
            drop(resources.take());
            wake.request_render();
        });
        unsafe { command.addCompletedHandler(RcBlock::as_ptr(&completed)) };
        command.commit();
        Ok(Some(Submission { command, frame }))
    }
}

fn descriptor(
    format: MTLPixelFormat,
    width: usize,
    height: usize,
    usage: MTLTextureUsage,
    storage: MTLStorageMode,
) -> Retained<MTLTextureDescriptor> {
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, width, height, false,
        )
    };
    desc.setStorageMode(storage);
    desc.setUsage(usage);
    desc
}

fn planes(
    device: &ProtocolObject<dyn MTLDevice>,
    buffer: &CVPixelBuffer,
    depth: Planes,
    usage: MTLTextureUsage,
) -> Result<[Texture; 2], String> {
    Ok([
        plane(device, buffer, depth, usage, 0)?,
        plane(device, buffer, depth, usage, 1)?,
    ])
}

fn plane(
    device: &ProtocolObject<dyn MTLDevice>,
    buffer: &CVPixelBuffer,
    depth: Planes,
    usage: MTLTextureUsage,
    i: usize,
) -> Result<Texture, String> {
    let surface = CVPixelBufferGetIOSurface(Some(buffer)).ok_or("Metal 视频帧缺少 IOSurface")?;
    let formats = match depth {
        Planes::EightBit => [MTLPixelFormat::R8Unorm, MTLPixelFormat::RG8Unorm],
        Planes::TenBit => [MTLPixelFormat::R16Unorm, MTLPixelFormat::RG16Unorm],
    };
    let desc = descriptor(
        formats[i],
        CVPixelBufferGetWidthOfPlane(buffer, i),
        CVPixelBufferGetHeightOfPlane(buffer, i),
        usage,
        MTLStorageMode::Shared,
    );
    device
        .newTextureWithDescriptor_iosurface_plane(&desc, &surface, i)
        .ok_or_else(|| format!("Metal 无法导入平面 {i}"))
}

struct Pool {
    size: [u32; 2],
    format: u32,
    buffers: CFRetained<CVPixelBufferPool>,
    limit: CFRetained<CFDictionary>,
}

impl Pool {
    fn new(size: [u32; 2], format: u32) -> Result<Self, String> {
        let surface = CFDictionary::<CFType, CFType>::empty();
        let attrs = CFDictionary::from_slices(
            &unsafe {
                [
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                    kCVPixelBufferWidthKey,
                    kCVPixelBufferHeightKey,
                    kCVPixelBufferPixelFormatTypeKey,
                ]
            },
            &[
                &*surface as &CFType,
                CFBoolean::new(true),
                &CFNumber::new_i32(size[0] as i32),
                &CFNumber::new_i32(size[1] as i32),
                &CFNumber::new_i32(format as i32),
            ],
        );
        let mut pool = ptr::null_mut();
        let status = unsafe {
            CVPixelBufferPool::create(None, None, Some(attrs.as_opaque()), NonNull::from(&mut pool))
        };
        let pool = NonNull::new(pool)
            .filter(|_| status == kCVReturnSuccess)
            .ok_or_else(|| format!("CoreVideo 帧池创建失败（{status}）"))?;
        let limit = CFDictionary::from_slices(
            &[unsafe { kCVPixelBufferPoolAllocationThresholdKey }],
            &[&*CFNumber::new_i32(super::POOL_CAPACITY as i32)],
        );
        Ok(Self {
            size,
            format,
            buffers: unsafe { CFRetained::from_raw(pool) },
            limit: limit.as_opaque().retain(),
        })
    }

    fn allocate(&self) -> Result<Option<CFRetained<CVPixelBuffer>>, String> {
        let mut buffer = ptr::null_mut();
        let status = unsafe {
            CVPixelBufferPool::create_pixel_buffer_with_aux_attributes(
                None,
                &self.buffers,
                Some(&self.limit),
                NonNull::from(&mut buffer),
            )
        };
        if status == kCVReturnWouldExceedAllocationThreshold {
            return Ok(None);
        }
        let buffer = NonNull::new(buffer)
            .filter(|_| status == kCVReturnSuccess)
            .ok_or_else(|| format!("CoreVideo 帧池分配失败（{status}）"))?;
        Ok(Some(unsafe { CFRetained::from_raw(buffer) }))
    }
}

fn dispatch(encoder: &Encoder, pipeline: &Pipeline, textures: &[&Texture], grid: &Texture) {
    encoder.setComputePipelineState(pipeline);
    for (index, texture) in textures.iter().copied().chain([grid]).enumerate() {
        unsafe { encoder.setTexture_atIndex(Some(texture), index) };
    }
    encoder.dispatchThreads_threadsPerThreadgroup(
        MTLSize {
            width: grid.width(),
            height: grid.height(),
            depth: 1,
        },
        MTLSize { width: 16, height: 8, depth: 1 },
    );
}

fn constants<T: Copy>(encoder: &Encoder, index: usize, values: &[T]) {
    unsafe { encoder.setBytes_length_atIndex(NonNull::from(values).cast(), size_of_val(values), index) };
}

struct Network {
    quality: bool,
    size: [u32; 2],
    convert: Pipeline,
    convolve: Pipeline,
    upscale: Pipeline,
    weights: Vec<Vec<half::f16>>,
    scratch: Vec<Texture>,
}

impl Network {
    fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        library: &ProtocolObject<dyn MTLLibrary>,
        quality: bool,
        size: [u32; 2],
    ) -> Result<Self, String> {
        let weights = weights(quality).ok_or("Anime4K 权重无效")?;
        let desc = descriptor(
            MTLPixelFormat::RGBA16Float,
            size[0] as usize,
            size[1] as usize,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
            MTLStorageMode::Private,
        );
        let scratch = (0..if quality { 7 } else { 2 })
            .map(|_| device.newTextureWithDescriptor(&desc).ok_or("Metal 临时纹理分配失败"))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            quality,
            size,
            convert: pipeline(device, library, "convert_yuv")?,
            convolve: pipeline(device, library, "convolve")?,
            upscale: pipeline(device, library, if quality { "project" } else { "upscale" })?,
            weights,
            scratch,
        })
    }

    fn encode(
        &self,
        encoder: &Encoder,
        src: &[Texture; 2],
        dst: &[Texture; 2],
        yuv: Yuv,
        mirrored: bool,
    ) {
        let matrix = yuv.conversion();
        let offset = yuv.color.chroma_offset;
        constants(encoder, 0, matrix.as_flattened());
        constants(encoder, 1, &[offset[0], offset[1], f32::from(mirrored), 0.]);
        let scratch = &self.scratch;
        let last = scratch.len() - 1;
        dispatch(encoder, &self.convert, &[&src[0], &src[1], &dst[1]], &scratch[last]);
        let layers = if self.quality {
            &self.weights[..7]
        } else {
            &self.weights
        };
        for (i, weights) in layers.iter().enumerate() {
            constants(encoder, 0, weights);
            constants(encoder, 1, &[f32::from(i == 0)]);
            dispatch(
                encoder,
                &self.convolve,
                &[&scratch[(i + last) % scratch.len()]],
                &scratch[i % scratch.len()],
            );
        }
        constants(encoder, 0, &[matrix[0][0], f32::from(mirrored)]);
        if self.quality {
            constants(encoder, 1, &self.weights[7]);
            dispatch(
                encoder,
                &self.upscale,
                &[
                    &src[0],
                    &dst[0],
                    &scratch[0],
                    &scratch[1],
                    &scratch[2],
                    &scratch[3],
                    &scratch[4],
                    &scratch[5],
                ],
                &scratch[6],
            );
        } else {
            dispatch(encoder, &self.upscale, &[&src[0], &dst[0]], &scratch[last]);
        }
    }
}

fn weights(quality: bool) -> Option<Vec<Vec<half::f16>>> {
    let source = if quality {
        include_str!("../shaders/Anime4K_Upscale_CNN_x2_M.glsl")
    } else {
        include_str!("../shaders/Anime4K_Upscale_CNN_x2_S.glsl")
    };
    let mut layers = Vec::new();
    for body in source.split("vec4 hook() {").skip(1) {
        let Some((body, _)) = body.split_once("return result;") else {
            break;
        };
        let mut values = Vec::new();
        for line in body.lines().filter(|line| line.contains("result ")) {
            let (_, numbers) = line.split_once('(')?;
            let (numbers, _) = numbers.split_once(')')?;
            for number in numbers.split(',') {
                values.push(half::f16::from_f32(number.trim().parse::<f32>().ok()?));
            }
        }
        let count = match layers.len() {
            0 => 9,
            7 => 14,
            _ => 18,
        };
        if values.len() != count * 16 + 4 {
            return None;
        }
        layers.push(values);
    }
    (layers.len() == if quality { 8 } else { 4 }).then_some(layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use video_frame::macos::{Color, Hdr10, Matrix, Primaries, Range, Transfer};

    fn sample(hdr: bool) -> Arc<Frame> {
        pattern([32, 16], hdr, |x, _| if x < 16 { 48 } else { 192 })
    }

    fn pattern(size: [u32; 2], hdr: bool, luma: impl Fn(usize, usize) -> u8) -> Arc<Frame> {
        yuv_pattern(size, hdr, luma, |x| 112 + x as u8)
    }

    fn yuv_pattern(
        size: [u32; 2],
        hdr: bool,
        luma: impl Fn(usize, usize) -> u8,
        chroma: impl Fn(usize) -> u8,
    ) -> Arc<Frame> {
        let format = if hdr {
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
        } else {
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        };
        let pool = Pool::new(size, format).unwrap();
        let buffer = pool.allocate().unwrap().unwrap();
        let flags = CVPixelBufferLockFlags::empty();
        unsafe {
            assert_eq!(CVPixelBufferLockBaseAddress(&buffer, flags), kCVReturnSuccess);
            for plane in 0..2 {
                let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, plane);
                let base = CVPixelBufferGetBaseAddressOfPlane(&buffer, plane).cast::<u8>();
                for row in 0..CVPixelBufferGetHeightOfPlane(&buffer, plane) {
                    for x in 0..size[0] as usize {
                        let value: u8 = if plane == 0 { luma(x, row) } else { chroma(x) };
                        let line = base.add(row * stride);
                        if hdr {
                            line.cast::<u16>()
                                .add(x)
                                .write((u16::from(value) * 4 + (x % 4) as u16) << 6);
                        } else {
                            line.add(x).write(value);
                        }
                    }
                }
            }
            assert_eq!(CVPixelBufferUnlockBaseAddress(&buffer, flags), kCVReturnSuccess);
        }
        let color = Color {
            primaries: if hdr { Primaries::Bt2020 } else { Primaries::Bt709 },
            matrix: if hdr { Matrix::Bt2020 } else { Matrix::Bt709 },
            transfer: if hdr { Transfer::Pq } else { Transfer::Bt1886 },
            range: Range::Limited,
            chroma_offset: [-0.5, 0.],
            hdr: Hdr10 {
                mastering_primaries: [0.; 8],
                min_luma: 0.005,
                max_luma: 1000.,
                max_cll: 900.,
                max_fall: 300.,
            },
        };
        Arc::new(Frame::new_yuv(buffer, color, 2.5, 7, Arc::default()).unwrap())
    }

    fn render(metal: &mut Metal, frame: &Arc<Frame>, filter: Filter, mirrored: bool) -> Arc<Frame> {
        let job = metal
            .submit(frame.clone(), filter, mirrored, Arc::default(), Wake::new())
            .unwrap()
            .unwrap();
        job.command.waitUntilCompleted();
        assert!(job.complete().unwrap());
        job.frame
    }

    fn plane_bytes(frame: &Frame, plane: usize) -> Vec<u8> {
        let buffer = frame.image_buffer();
        let flags = CVPixelBufferLockFlags::ReadOnly;
        let w = frame.size()[0] as usize;
        let h = CVPixelBufferGetHeightOfPlane(buffer, plane);
        let mut values = Vec::with_capacity(w * h);
        unsafe {
            assert_eq!(CVPixelBufferLockBaseAddress(buffer, flags), kCVReturnSuccess);
            let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
            let base = CVPixelBufferGetBaseAddressOfPlane(buffer, plane).cast::<u8>();
            for row in 0..h {
                values.extend_from_slice(std::slice::from_raw_parts(base.add(row * stride), w));
            }
            assert_eq!(CVPixelBufferUnlockBaseAddress(buffer, flags), kCVReturnSuccess);
        }
        values
    }

    #[test]
    fn apple_reconstruction_keeps_flat_areas_and_corrects_edge_brightness() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let mut metal = Metal::new().unwrap();
        let source = sample(false);
        let flat = pattern([64, 32], false, |_, _| 128);
        let output = render(&mut metal, &source, Filter::Apple(flat), false);
        let pixels = plane_bytes(&output, 0);
        assert_eq!(pixels.len(), 64 * 32);
        for row in pixels.as_chunks::<64>().0 {
            assert!(row[..31].iter().all(|&v| v == 48));
            assert!(row[31].abs_diff(68) <= 1);
            assert!(row[32].abs_diff(176) <= 1);
            assert!(row[33..].iter().all(|&v| v == 192));
        }
    }

    #[test]
    fn spatial_sampling_matches_pixel_centers_on_a_two_axis_ramp() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let mut metal = Metal::new().unwrap();
        let source = pattern([32, 16], false, |x, y| (24 + 3 * x + 5 * y) as u8);
        let result = render(&mut metal, &source, Filter::Spatial([48, 24]), false);
        let pixels = plane_bytes(&result, 0);
        let center = |i: usize| (i as f32 + 0.5) / 1.5 - 0.5;
        for y in 3..21 {
            for x in 3..45 {
                let expected = (24. + 3. * center(x) + 5. * center(y)).round() as u8;
                assert!(pixels[y * 48 + x].abs_diff(expected) <= 1, "at {x},{y}");
            }
        }
    }

    #[test]
    fn mirror_preserves_chroma_siting_hdr_and_timing() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let mut metal = Metal::new().unwrap();
        for hdr in [false, true] {
            let source = sample(hdr);
            let result = render(&mut metal, &source, Filter::Mirror, true);
            let yuv = result.yuv().unwrap();
            assert_eq!(yuv.color.chroma_offset, [0.5, 0.]);
            assert_eq!((yuv.pts, yuv.generation), (2.5, 7));
            assert_eq!(yuv.color.hdr.max_cll, 900.);
            assert_eq!(yuv.color.transfer, source.yuv().unwrap().color.transfer);
            let mut expected = source.capture().unwrap().into_bgra();
            image::imageops::flip_horizontal_in_place(&mut expected);
            assert_eq!(result.capture().unwrap().into_bgra(), expected);
        }
    }

    #[test]
    fn anime_chroma_tracks_correlated_luma_edges() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let mut metal = Metal::new().unwrap();
        let edge = |x| if x < 16 { 64 } else { 192 };
        let source = yuv_pattern([32, 16], false, |x, _| edge(x), edge);
        for quality in [false, true] {
            let output = render(&mut metal, &source, Filter::Anime4k { quality }, false);
            let uv = plane_bytes(&output, 1);
            for row in uv.as_chunks::<64>().0 {
                assert!(row[30] < 90 && row[32] > 170, "{:?}", &row[28..36]);
            }
        }
    }

    #[test]
    fn both_networks_preserve_edge_direction_and_mirror_the_enhanced_result() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let mut metal = Metal::new().unwrap();
        let source = sample(false);
        let mut previous = None;
        for quality in [false, true] {
            let output = render(&mut metal, &source, Filter::Anime4k { quality }, false);
            assert_eq!(output.size(), [64, 32]);
            let mut pixels = output.capture().unwrap().into_bgra();
            assert!(pixels[(12, 8)][1] < 80 && pixels[(50, 8)][1] > 160);
            assert_ne!(previous.as_ref(), Some(&pixels));
            previous = Some(pixels.clone());
            image::imageops::flip_horizontal_in_place(&mut pixels);
            let mirror = render(&mut metal, &source, Filter::Anime4k { quality }, true);
            assert_eq!(mirror.capture().unwrap().into_bgra(), pixels);
        }
    }

    #[test]
    fn spatial_scaling_preserves_edge_direction_and_mirrors_the_scaled_frame() {
        if MTLCreateSystemDefaultDevice().is_none() {
            return;
        }
        let mut metal = Metal::new().unwrap();
        let source = sample(false);
        let output = render(&mut metal, &source, Filter::Spatial([48, 24]), false);
        assert_eq!(output.size(), [48, 24]);
        let mut expected = output.capture().unwrap().into_bgra();
        assert!(expected[(8, 8)][1] < 80 && expected[(40, 8)][1] > 160);
        image::imageops::flip_horizontal_in_place(&mut expected);
        let mirror = render(&mut metal, &source, Filter::Spatial([48, 24]), true);
        assert_eq!(mirror.capture().unwrap().into_bgra(), expected);
    }

    #[test]
    fn pool_applies_backpressure_until_a_consumer_releases_a_frame() {
        let pool = Pool::new([32, 16], kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange).unwrap();
        let mut held: Vec<_> = (0..3).map(|_| pool.allocate().unwrap().unwrap()).collect();
        assert!(pool.allocate().unwrap().is_none());
        held.pop();
        assert!(pool.allocate().unwrap().is_some());
    }
}
