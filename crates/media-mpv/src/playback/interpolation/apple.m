#import <Foundation/Foundation.h>
#import <VideoToolbox/VideoToolbox.h>

#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencyFrameInterpolation.h>)
#import <VideoToolbox/VTFrameProcessor_LowLatencyFrameInterpolation.h>

API_AVAILABLE(macos(26.0))
@interface GGInterpolation : NSObject {
@public
    VTFrameProcessor *processor;
    CVPixelBufferPoolRef pool;
    NSDictionary *limit;
    VTPixelTransferSessionRef transfer;
    CVPixelBufferRef inputs[2];
    CVPixelBufferRef intermediate;
}
@end

@implementation GGInterpolation
- (void)dealloc {
    [processor endSession];
    if (pool) CVPixelBufferPoolRelease(pool);
    if (transfer) {
        VTPixelTransferSessionInvalidate(transfer);
        CFRelease(transfer);
    }
    for (int i = 0; i < 2; ++i) {
        if (inputs[i]) CVPixelBufferRelease(inputs[i]);
    }
    if (intermediate) CVPixelBufferRelease(intermediate);
}
@end
#endif

bool gg_interpolation_supported(void) {
#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencyFrameInterpolation.h>)
    if (@available(macOS 26.0, *)) {
        return [VTLowLatencyFrameInterpolationConfiguration isSupported];
    }
#endif
    return false;
}

void *gg_interpolation_create(CVPixelBufferRef input, bool high) {
#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencyFrameInterpolation.h>)
    if (@available(macOS 26.0, *)) {
        @autoreleasepool {
            size_t w = CVPixelBufferGetWidth(input), h = CVPixelBufferGetHeight(input);
            if (MAX(w,h) > 1920 || MIN(w,h) > 1080) return NULL;
            double ratio = fmin(1., fmin((high ? 1280. : 960.) / MAX(w,h), (high ? 720. : 544.) / MIN(w,h)));
            size_t width = MAX(16, (size_t)round(w * ratio / 16.) * 16);
            size_t height = MAX(16, (size_t)round(h * ratio / 16.) * 16);
            VTLowLatencyFrameInterpolationConfiguration *config =
                [[VTLowLatencyFrameInterpolationConfiguration alloc] initWithFrameWidth:width
                    frameHeight:height numberOfInterpolatedFrames:1];
            OSType format = CVPixelBufferGetPixelFormatType(input);
            if (![config.frameSupportedPixelFormats containsObject:@(format)]) return NULL;
            NSMutableDictionary *attrs = [config.destinationPixelBufferAttributes mutableCopy];
            if ([attrs[(id)kCVPixelBufferPixelFormatTypeKey] unsignedIntValue] != format) return NULL;
            attrs[(id)kCVPixelBufferMetalCompatibilityKey] = @YES;
            GGInterpolation *session = [GGInterpolation new];
            if (width != w || height != h) {
                if (VTPixelTransferSessionCreate(NULL, &session->transfer)) return NULL;
                for (int i = 0; i < 2; ++i) {
                    if (CVPixelBufferCreate(NULL, width, height, format,
                        (__bridge CFDictionaryRef)config.sourcePixelBufferAttributes, &session->inputs[i])) return NULL;
                }
                if (CVPixelBufferCreate(NULL, width, height, format, (__bridge CFDictionaryRef)attrs,
                    &session->intermediate)) return NULL;
                attrs[(id)kCVPixelBufferWidthKey] = @(w);
                attrs[(id)kCVPixelBufferHeightKey] = @(h);
            }
            session->limit = @{(id)kCVPixelBufferPoolAllocationThresholdKey: @4};
            if (CVPixelBufferPoolCreate(NULL, NULL, (__bridge CFDictionaryRef)attrs, &session->pool)) return NULL;
            session->processor = [VTFrameProcessor new];
            NSError *error = nil;
            if (![session->processor startSessionWithConfiguration:config error:&error]) return NULL;
            return (__bridge_retained void *)session;
        }
    }
#endif
    return NULL;
}

void gg_interpolation_destroy(void *handle) {
    @autoreleasepool { CFBridgingRelease(handle); }
}

float gg_interpolation_difference(CVPixelBufferRef a, CVPixelBufferRef b, float *changed) {
    size_t w = CVPixelBufferGetWidth(b), h = CVPixelBufferGetHeight(b);
    if (!w || !h || CVPixelBufferGetPixelFormatType(a) != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ||
        CVPixelBufferGetPixelFormatType(b) != CVPixelBufferGetPixelFormatType(a) ||
        CVPixelBufferGetWidth(a) != w || CVPixelBufferGetHeight(a) != h) return -1;
    if (CVPixelBufferLockBaseAddress(a, kCVPixelBufferLock_ReadOnly)) return -1;
    if (CVPixelBufferLockBaseAddress(b, kCVPixelBufferLock_ReadOnly)) {
        CVPixelBufferUnlockBaseAddress(a, kCVPixelBufferLock_ReadOnly);
        return -1;
    }
    const uint8_t *left = CVPixelBufferGetBaseAddressOfPlane(a, 0);
    const uint8_t *right = CVPixelBufferGetBaseAddressOfPlane(b, 0);
    size_t sa = CVPixelBufferGetBytesPerRowOfPlane(a, 0);
    size_t sb = CVPixelBufferGetBytesPerRowOfPlane(b, 0);
    int total = 0, count = 0;
    if (left && right) {
        for (size_t j = 0; j < 36; ++j) {
            size_t y = (2*j+1)*h/72;
            for (size_t i = 0; i < 64; ++i) {
                size_t x = (2*i+1)*w/128;
                int d = abs(left[sa*y+x] - right[sb*y+x]);
                total += d;
                count += d > 12;
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(b, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferUnlockBaseAddress(a, kCVPixelBufferLock_ReadOnly);
    *changed = count / 2304.f;
    return left && right ? total / 2304.f : -1;
}

int32_t gg_interpolation_process(void *handle, CVPixelBufferRef previous, CVPixelBufferRef current,
    double start, double end, double midpoint, CVPixelBufferRef *output) {
#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencyFrameInterpolation.h>)
    if (@available(macOS 26.0, *)) {
        @autoreleasepool {
            GGInterpolation *session = (__bridge GGInterpolation *)handle;
            if (session->transfer) {
                if (VTPixelTransferSessionTransferImage(session->transfer, previous, session->inputs[0]) ||
                    VTPixelTransferSessionTransferImage(session->transfer, current, session->inputs[1]))
                    return kCVReturnInvalidArgument;
                previous = session->inputs[0];
                current = session->inputs[1];
            }
            CVPixelBufferRef buffer = NULL;
            OSStatus status = CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(NULL, session->pool,
                (__bridge CFDictionaryRef)session->limit, &buffer);
            if (status != noErr) return status;
            CVBufferPropagateAttachments(current, buffer);
            VTFrameProcessorFrame *a = [[VTFrameProcessorFrame alloc] initWithBuffer:previous
                presentationTimeStamp:CMTimeMakeWithSeconds(start, 1000000)];
            VTFrameProcessorFrame *b = [[VTFrameProcessorFrame alloc] initWithBuffer:current
                presentationTimeStamp:CMTimeMakeWithSeconds(end, 1000000)];
            VTFrameProcessorFrame *mid = [[VTFrameProcessorFrame alloc] initWithBuffer:(session->intermediate ?: buffer)
                presentationTimeStamp:CMTimeMakeWithSeconds(midpoint, 1000000)];
            NSError *error = nil;
            if (a && b && mid) {
                VTLowLatencyFrameInterpolationParameters *params =
                    [[VTLowLatencyFrameInterpolationParameters alloc] initWithSourceFrame:b
                        previousFrame:a interpolationPhase:@[@0.5f] destinationFrames:@[mid]];
                if (params && [session->processor processWithParameters:params error:&error]) {
                    if (session->transfer && VTPixelTransferSessionTransferImage(session->transfer,
                        session->intermediate, buffer)) {
                        CVPixelBufferRelease(buffer);
                        return kCVReturnInvalidArgument;
                    }
                    *output = buffer;
                    return noErr;
                }
            }
            CVPixelBufferRelease(buffer);
            return (int32_t)error.code ?: kCVReturnInvalidArgument;
        }
    }
#endif
    return kCVReturnUnsupported;
}
