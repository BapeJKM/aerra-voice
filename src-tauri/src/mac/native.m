#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreAudio/CoreAudio.h>
#import <AVFoundation/AVFoundation.h>
#include <unistd.h>

int av_language(void) {
    @autoreleasepool {
        NSString *lang = NSLocale.preferredLanguages.firstObject;
        return [lang hasPrefix:@"ru"] ? 1 : [lang hasPrefix:@"uk"] ? 2 : 0;
    }
}

uint32_t av_output_device(void) {
    AudioObjectPropertyAddress addr = {kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
    UInt32 device = 0, size = sizeof(device);
    AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, 0, NULL, &size, &device);
    return device;
}

bool av_volume(uint32_t device, float *value, bool set) {
    AudioObjectPropertyAddress addr = {kAudioDevicePropertyVolumeScalar,
        kAudioDevicePropertyScopeOutput, kAudioObjectPropertyElementMain};
    UInt32 size = sizeof(*value);
    if (set) return AudioObjectSetPropertyData(device,&addr,0,NULL,size,value)==noErr;
    return AudioObjectGetPropertyData(device,&addr,0,NULL,&size,value)==noErr;
}

// macOS virtual key positions mapped to the shared shortcut vocabulary.
static const unsigned keys[128] = {
    'A','S','D','F','H','G','Z','X','C','V',0,'B','Q','W','E','R',
    'Y','T','1','2','3','4','6','5',0,'9','7',0,'8','0',0,'O',
    'U',0,'I','P',0,'L','J',0,'K',0,0,0,0,'N','M',0,
    [49]=32,[53]=27,[54]=0x5c,[55]=0x5b,[56]=0xa0,[57]=0x14,
    [58]=0xa4,[59]=0xa2,[60]=0xa1,[61]=0xa5,[62]=0xa3,
    [64]=0x80,[79]=0x81,[80]=0x82,[90]=0x83,[96]=0x74,[97]=0x75,
    [98]=0x76,[99]=0x72,[100]=0x77,[101]=0x78,[103]=0x7a,[105]=0x7c,
    [106]=0x7f,[107]=0x7d,[109]=0x79,[111]=0x7b,[113]=0x7e,[114]=0x2d,
    [118]=0x73,[120]=0x71,[122]=0x70,[123]=0x25,[124]=0x27,[125]=0x28,[126]=0x26
};
typedef bool (*KeyFn)(void *,unsigned,bool);
typedef struct {void *ctx; KeyFn key; CFMachPortRef tap;} Listener;
static CGEventRef shortcut(CGEventTapProxy proxy,CGEventType kind,CGEventRef event,void *context) {
    Listener *s=context;
    if (kind==kCGEventTapDisabledByTimeout || kind==kCGEventTapDisabledByUserInput) {
        s->key(s->ctx,0,false);
        CGEventTapEnable(s->tap,true);
        return event;
    }
    if (!event || CGEventGetIntegerValueField(event,kCGEventSourceUnixProcessID)==getpid()) return event;
    unsigned code=(unsigned)CGEventGetIntegerValueField(event,kCGKeyboardEventKeycode);
    if (code>=128 || !keys[code]) return event;
    bool down=kind==kCGEventKeyDown;
    if (kind==kCGEventFlagsChanged) {
        down=code==57 ? (CGEventGetFlags(event)&kCGEventFlagMaskAlphaShift)!=0 :
            CGEventSourceKeyState(kCGEventSourceStateHIDSystemState,code);
    }
    return s->key(s->ctx,keys[code],down) ? NULL : event;
}

void av_run_keys(void *ctx,KeyFn key) {
    @autoreleasepool {
        // Unattended packaging checks do not request access to the runner.
        if ([NSProcessInfo.processInfo.arguments containsObject:@"--smoke-test"]) return;
        NSDictionary *options=@{(__bridge NSString *)kAXTrustedCheckOptionPrompt:@YES};
        if (!AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options)) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (AXIsProcessTrusted()) return;
                NSAlert *message=[NSAlert new];
                message.messageText=@"Enable dictation shortcuts";
                message.informativeText=@"Allow Aerra Voice in System Settings > Privacy & Security > Accessibility. Until then, shortcuts and typing into other apps are unavailable. If needed, reopen Aerra Voice after granting access.";
                [message addButtonWithTitle:@"OK"];
                [message runModal];
            });
        }
        if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]==AVAuthorizationStatusNotDetermined)
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {}];
        Listener listener={ctx,key,NULL};
        CGEventMask mask=CGEventMaskBit(kCGEventKeyDown)|CGEventMaskBit(kCGEventKeyUp)|CGEventMaskBit(kCGEventFlagsChanged);
        while (!listener.tap) {
            if (AXIsProcessTrusted()) listener.tap=CGEventTapCreate(kCGSessionEventTap,
                kCGHeadInsertEventTap,kCGEventTapOptionDefault,mask,shortcut,&listener);
            if (!listener.tap) sleep(2);
        }
        CFRunLoopSourceRef source=CFMachPortCreateRunLoopSource(NULL,listener.tap,0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(),source,kCFRunLoopCommonModes);
        CGEventTapEnable(listener.tap,true);
        CFRunLoopRun();
        CFRelease(source);
        CFRelease(listener.tap);
    }
}

uintptr_t av_front(void) {
    @autoreleasepool {
        pid_t pid=NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
        if (pid<=0 || !AXIsProcessTrusted()) return 0;
        // A process can own multiple documents. Only retain accessibility
        // identities, never the text or the title of the focused control.
        static AXUIElementRef lastWindow, lastField;
        static uint32_t generation;
        @synchronized([NSWorkspace class]) {
            AXUIElementRef app=AXUIElementCreateApplication(pid);
            if (!app) return 0;
            AXUIElementSetMessagingTimeout(app,0.12);
            CFTypeRef window=NULL, field=NULL;
            AXUIElementCopyAttributeValue(app,kAXFocusedWindowAttribute,&window);
            AXUIElementCopyAttributeValue(app,kAXFocusedUIElementAttribute,&field);
            CFRelease(app);
            if (!window || !field || pid!=NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier) {
                if (window) CFRelease(window);
                if (field) CFRelease(field);
                return 0;
            }
            if (!lastWindow || !CFEqual(lastWindow,window) || !CFEqual(lastField,field)) ++generation;
            if (lastWindow) CFRelease(lastWindow);
            if (lastField) CFRelease(lastField);
            lastWindow=(AXUIElementRef)window;
            lastField=(AXUIElementRef)field;
            return ((uintptr_t)generation<<32) | (uint32_t)pid;
        }
    }
}

extern bool av_cancelled(const void *flag);
static bool sendKey(uintptr_t target,NSString *text,const void *flag) {
    pid_t pid=(pid_t)target;
    bool paste=text==nil;
    CGKeyCode code=paste?9:0;
    CGEventRef down=CGEventCreateKeyboardEvent(NULL,code,true);
    CGEventRef up=CGEventCreateKeyboardEvent(NULL,code,false);
    bool ok=down && up && av_front()==target && !av_cancelled(flag);
    if (ok) {
        CGEventSetFlags(down,paste?kCGEventFlagMaskCommand:0);
        CGEventSetFlags(up,paste?kCGEventFlagMaskCommand:0);
        if (!paste) {
            UniChar chars[2];
            [text getCharacters:chars range:NSMakeRange(0,text.length)];
            CGEventKeyboardSetUnicodeString(down,text.length,chars);
            CGEventKeyboardSetUnicodeString(up,text.length,chars);
        }
        CGEventPostToPid(pid,down);
        CGEventPostToPid(pid,up);
    }
    if (down) CFRelease(down);
    if (up) CFRelease(up);
    return ok;
}

bool av_output(uintptr_t target,const uint8_t *bytes,size_t len,int mode,bool keep,const void *flag) {
    @autoreleasepool {
        NSString *text=[[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding];
        if (!text || (mode && (!target || av_front()!=target || !AXIsProcessTrusted()))) return false;
        if (mode==1) return text.length<=2 && sendKey(target,text,flag);
        NSPasteboard *board=NSPasteboard.generalPasteboard;
        NSInteger before=board.changeCount;
        NSMutableArray *saved=[NSMutableArray array];
        if (!keep) {
            for (NSPasteboardItem *item in board.pasteboardItems) {
                NSPasteboardItem *copy=[NSPasteboardItem new];
                for (NSString *type in item.types) {
                    NSData *data=[item dataForType:type];
                    if (!data || ![copy setData:data forType:type]) return false;
                }
                [saved addObject:copy];
            }
        }
        if ((mode && av_front()!=target) || av_cancelled(flag) || board.changeCount!=before) return false;
        [board clearContents];
        bool ok=[board setString:text forType:NSPasteboardTypeString];
        NSInteger written=board.changeCount;
        if (ok && mode==2) ok=sendKey(target,nil,flag);
        if (!keep) {
            if (ok) usleep(350000);
            if (board.changeCount==written) {
                [board clearContents];
                if (saved.count && ![board writeObjects:saved]) return false;
            }
        }
        return ok;
    }
}
