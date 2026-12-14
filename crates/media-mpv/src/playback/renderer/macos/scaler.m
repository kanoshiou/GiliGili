#import <Foundation/Foundation.h>
#import <VideoToolbox/VideoToolbox.h>

#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencySuperResolutionScaler.h>)
#import <VideoToolbox/VTFrameProcessor_LowLatencySuperResolutionScaler.h>

API_AVAILABLE(macos(26.0))
@interface GGScaler : NSObject {
@public
    VTFrameProcessor *processor;
    CVPixelBufferPoolRef pool;
    CVPixelBufferRef aligned;
    VTPixelTransferSessionRef transfer;
    NSDictionary *sourceAttributes;
    NSDictionary *limit;
}
@end

@implementation GGScaler
- (void)dealloc {
    [processor endSession];
    if (transfer) {
        VTPixelTransferSessionInvalidate(transfer);
        CFRelease(transfer);
    }
    if (aligned) CVPixelBufferRelease(aligned);
    if (pool) CVPixelBufferPoolRelease(pool);
}
@end

static BOOL needsAlignment(CVPixelBufferRef input, NSDictionary *attrs) {
    size_t left, right, top, bottom;
    CVPixelBufferGetExtendedPixels(input, &left, &right, &top, &bottom);
    return left < [attrs[(id)kCVPixelBufferExtendedPixelsLeftKey] unsignedIntegerValue] ||
           right < [attrs[(id)kCVPixelBufferExtendedPixelsRightKey] unsignedIntegerValue] ||
           top < [attrs[(id)kCVPixelBufferExtendedPixelsTopKey] unsignedIntegerValue] ||
           bottom < [attrs[(id)kCVPixelBufferExtendedPixelsBottomKey] unsignedIntegerValue];
}

static OSStatus prepareInput(GGScaler *session, CVPixelBufferRef *buffer) API_AVAILABLE(macos(26.0));
static OSStatus prepareInput(GGScaler *session, CVPixelBufferRef *buffer) {
    if (!needsAlignment(*buffer, session->sourceAttributes)) return noErr;
    if (!session->aligned) {
        CVReturn status = CVPixelBufferCreate(NULL, CVPixelBufferGetWidth(*buffer),
            CVPixelBufferGetHeight(*buffer), CVPixelBufferGetPixelFormatType(*buffer),
            (__bridge CFDictionaryRef)session->sourceAttributes, &session->aligned);
        if (status != kCVReturnSuccess) return status;
    }
    if (!session->transfer) {
        OSStatus status = VTPixelTransferSessionCreate(NULL, &session->transfer);
        if (status != noErr) return status;
    }
    OSStatus status = VTPixelTransferSessionTransferImage(session->transfer, *buffer, session->aligned);
    *buffer = session->aligned;
    return status;
}
#endif

void *gg_scaler_create(uint32_t width, uint32_t height, uint32_t format,
                       uint32_t preferred, uint32_t capacity, int32_t *status) {
#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencySuperResolutionScaler.h>)
    if (@available(macOS 26.0, *)) {
        if (![VTLowLatencySuperResolutionScalerConfiguration isSupported]) return NULL;
        NSArray<NSNumber *> *factors = [VTLowLatencySuperResolutionScalerConfiguration
            supportedScaleFactorsForFrameWidth:width frameHeight:height];
        float scale = 0;
        for (NSNumber *factor in factors) {
            float value = factor.floatValue;
            if (value > 1 && (!scale || fabsf(value - preferred) < fabsf(scale - preferred))) {
                scale = value;
            }
        }
        if (!scale) return NULL;
        VTLowLatencySuperResolutionScalerConfiguration *config =
            [[VTLowLatencySuperResolutionScalerConfiguration alloc] initWithFrameWidth:width
                frameHeight:height scaleFactor:scale];
        if (![config.frameSupportedPixelFormats containsObject:@(format)]) return NULL;
        NSMutableDictionary *attrs = [config.destinationPixelBufferAttributes mutableCopy];
        if ([attrs[(id)kCVPixelBufferPixelFormatTypeKey] unsignedIntValue] != format) return NULL;
        attrs[(id)kCVPixelBufferMetalCompatibilityKey] = @YES;
        GGScaler *session = [GGScaler new];
        session->sourceAttributes = config.sourcePixelBufferAttributes;
        session->limit = @{(id)kCVPixelBufferPoolAllocationThresholdKey: @(capacity)};
        *status = CVPixelBufferPoolCreate(NULL, NULL, (__bridge CFDictionaryRef)attrs, &session->pool);
        if (*status != noErr) return NULL;
        VTFrameProcessor *processor = [VTFrameProcessor new];
        NSError *error = nil;
        if (![processor startSessionWithConfiguration:config error:&error]) {
            *status = (int32_t)error.code ?: -1;
            return NULL;
        }
        session->processor = processor;
        return (__bridge_retained void *)session;
    }
#endif
    return NULL;
}

int32_t gg_scaler_process(void *handle, CVPixelBufferRef input, double pts, CVPixelBufferRef *output) {
#if __has_include(<VideoToolbox/VTFrameProcessor_LowLatencySuperResolutionScaler.h>)
    if (@available(macOS 26.0, *)) {
        GGScaler *session = (__bridge GGScaler *)handle;
        OSStatus status = prepareInput(session, &input);
        if (status != noErr) return status;
        CVPixelBufferRef buffer = NULL;
        status = CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(NULL, session->pool,
            (__bridge CFDictionaryRef)session->limit, &buffer);
        if (status != noErr) return status;
        CMTime time = CMTimeMakeWithSeconds(pts, 1000000);
        VTFrameProcessorFrame *src = [[VTFrameProcessorFrame alloc] initWithBuffer:input presentationTimeStamp:time];
        VTFrameProcessorFrame *dst = [[VTFrameProcessorFrame alloc] initWithBuffer:buffer presentationTimeStamp:time];
        if (src && dst) {
            VTLowLatencySuperResolutionScalerParameters *params =
                [[VTLowLatencySuperResolutionScalerParameters alloc] initWithSourceFrame:src destinationFrame:dst];
            NSError *error = nil;
            if (params && [session->processor processWithParameters:params error:&error]) {
                *output = buffer;
                return noErr;
            }
            status = (int32_t)error.code ?: -1;
        }
        CVPixelBufferRelease(buffer);
        return status ?: kCVReturnInvalidArgument;
    }
#endif
    return kCVReturnUnsupported;
}

void gg_scaler_destroy(void *handle) {
    CFBridgingRelease(handle);
}
