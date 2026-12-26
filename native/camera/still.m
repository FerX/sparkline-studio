// Bounded local video capture. Never requests microphone access.
#import <AVFoundation/AVFoundation.h>

@interface SparkStill : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate>
@property(nonatomic,strong) dispatch_semaphore_t ready;
@property(nonatomic,strong) NSData *image;
@property(nonatomic) uint32_t width,height;
@property(nonatomic) int result;
@end
@implementation SparkStill
- (void)captureOutput:(AVCaptureOutput *)output didOutputSampleBuffer:(CMSampleBufferRef)sample fromConnection:(AVCaptureConnection *)connection {
    if (self.result != -1) return;
    CVPixelBufferRef pixel = CMSampleBufferGetImageBuffer(sample);
    if (!pixel || CVPixelBufferGetPixelFormatType(pixel) != kCVPixelFormatType_32BGRA) return;
    size_t w = CVPixelBufferGetWidth(pixel), h = CVPixelBufferGetHeight(pixel);
    if (w < 64 || h < 64 || w > 4096 || h > 4096 || w*h > 3840*2160) {
        self.result = 4;
    } else {
        NSMutableData *data = [NSMutableData dataWithLength:w*h*3];
        if (!data || CVPixelBufferLockBaseAddress(pixel,kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return;
        const uint8_t *base = CVPixelBufferGetBaseAddress(pixel);
        size_t stride = CVPixelBufferGetBytesPerRow(pixel);
        if (base && stride >= w*4) {
            uint8_t *dst = data.mutableBytes;
            for (size_t y=0;y<h;y++) {
                const uint8_t *src=base+y*stride;
                for(size_t x=0;x<w;x++,src+=4) {
                    *dst++=src[2]; *dst++=src[1]; *dst++=src[0];
                }
            }
            self.image=data; self.width=(uint32_t)w; self.height=(uint32_t)h; self.result=0;
        } else self.result=1;
        CVPixelBufferUnlockBaseAddress(pixel,kCVPixelBufferLock_ReadOnly);
    }
    dispatch_semaphore_signal(self.ready);
}
@end

int spark_video_devices(uint8_t *buf,size_t cap) {
    @autoreleasepool {
        @try {
            NSMutableArray *devices=[NSMutableArray array];
            // Include external UVC devices on pre-Sonoma systems too.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            for(AVCaptureDevice *d in [AVCaptureDevice devicesWithMediaType:AVMediaTypeVideo])
                [devices addObject:@{@"label":d.localizedName,@"id":d.uniqueID}];
#pragma clang diagnostic pop
            NSData *json=[NSJSONSerialization dataWithJSONObject:devices options:0 error:nil];
            if (!json || json.length>cap) return -1;
            memcpy(buf,json.bytes,json.length);
            return (int)json.length;
        } @catch(NSException *exception) {return -1;}
    }
}

typedef int (*SparkCancel)(const void *);
static int wait_for(dispatch_semaphore_t signal, int ticks, const void *token, SparkCancel cancel) {
    for(int i=0;i<ticks;i++){
        if(cancel(token))return 5;
        if(!dispatch_semaphore_wait(signal,dispatch_time(DISPATCH_TIME_NOW,50*NSEC_PER_MSEC)))return 0;
    }
    return 3;
}
int spark_video_frame(const char *identifier,void *sink,int (*send)(void *,const uint8_t *,uint32_t,uint32_t),const void *token,SparkCancel cancel) {
    @autoreleasepool {
        AVCaptureSession *session=nil;
        AVCaptureVideoDataOutput *output=nil;
        @try {
            if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSCameraUsageDescription"]) return 2;
            if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]==AVAuthorizationStatusNotDetermined) {
                dispatch_semaphore_t done=dispatch_semaphore_create(0);
                [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL granted){dispatch_semaphore_signal(done);}];
                int wait=wait_for(done,1200,token,cancel);
                if(wait)return wait;
            }
            if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]!=AVAuthorizationStatusAuthorized) return 2;
            AVCaptureDevice *dev=[AVCaptureDevice deviceWithUniqueID:[NSString stringWithUTF8String:identifier]];
            if (!dev || !dev.connected || ![dev hasMediaType:AVMediaTypeVideo] || cancel(token)) return 1;
            AVCaptureDeviceInput *input=[AVCaptureDeviceInput deviceInputWithDevice:dev error:nil];
            session=[AVCaptureSession new];
            if(!input || ![session canAddInput:input])return 1;
            [session addInput:input];
            if ([session canSetSessionPreset:AVCaptureSessionPreset1920x1080]) session.sessionPreset=AVCaptureSessionPreset1920x1080;
            output=[AVCaptureVideoDataOutput new];
            output.videoSettings=@{(id)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_32BGRA)};
            output.alwaysDiscardsLateVideoFrames=YES;
            if (![session canAddOutput:output])return 1;
            [session addOutput:output];
            SparkStill *receiver=[SparkStill new];
            receiver.result=-1;
            receiver.ready=dispatch_semaphore_create(0);
            dispatch_queue_t q=dispatch_queue_create("studio.camera",DISPATCH_QUEUE_SERIAL);
            [output setSampleBufferDelegate:receiver queue:q];
            [session startRunning];
            for (;;) {
            @autoreleasepool {
                int wait=wait_for(receiver.ready,100,token,cancel);
                if(wait)return wait;
                if(receiver.result)return receiver.result;
                if(!dev.connected || receiver.image.length!=(size_t)receiver.width*receiver.height*3)return 1;
                if(!send(sink,receiver.image.bytes,receiver.width,receiver.height))return 0;
                // Hand ownership back only after the RGB data has been copied.
                dispatch_sync(q, ^{ receiver.image=nil; receiver.result=-1; });
            }
        }
    } @catch(NSException *exception) {return 1;}
        @finally {
            @try {
                [output setSampleBufferDelegate:nil queue:NULL];
                [session stopRunning];
            } @catch(NSException *exception) {}
        }
    }
}
