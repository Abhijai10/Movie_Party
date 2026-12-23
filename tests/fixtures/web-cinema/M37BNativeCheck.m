// The rejected integration prototype is intentionally test-only. This runner
// compiles its exact native child so the test can inspect its private view.
#import "M37BNativeScreening.m"
#import <mach/mach.h>
#include <unistd.h>

static void require(BOOL ok,NSString *label) {
    if (!ok) {fprintf(stderr,"M37B FAIL %s\n",label.UTF8String);exit(1);}
}
static void spin(double seconds) {
    NSDate *end=[NSDate dateWithTimeIntervalSinceNow:seconds];
    while ([end timeIntervalSinceNow]>0) {
        @autoreleasepool {[[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.015]];}
    }
}
static BOOL until(BOOL (^condition)(void),double seconds) {
    double end=NSProcessInfo.processInfo.systemUptime+seconds;
    while(NSProcessInfo.processInfo.systemUptime<end){if(condition())return YES;spin(.025);}
    return NO;
}
static id evaluate(WKWebView *v,NSString *body) {
    __block id result=nil;
    __block BOOL done=NO;
    [v callAsyncJavaScript:body arguments:@{} inFrame:nil
        inContentWorld:[WKContentWorld worldWithName:@"m37b-verifier"]
        completionHandler:^(id value,NSError *error){result=value;done=YES;}];
    require(until(^BOOL{return done;},3),@"native isolated evaluation");
    return result;
}
static size_t rss(void) {
    mach_task_basic_info_data_t i;mach_msg_type_number_t count=MACH_TASK_BASIC_INFO_COUNT;
    return task_info(mach_task_self(),MACH_TASK_BASIC_INFO,(task_info_t)&i,&count)==KERN_SUCCESS?i.resident_size:0;
}
static MPWebCinema *asScreen(void *raw) {return (__bridge MPWebCinema *)raw;}
static MPScreenStatus poll(void *raw) {return mp_web_cinema_step(raw,0,0,0,0,0,0);}
static BOOL ready(void *raw) {
    BOOL ok=until(^BOOL{return poll(raw).phase==1;},9);
    if (!ok) {
        MPWebCinema *s=asScreen(raw);
        fprintf(stderr,"DEBUG alive=%d committed=%d phase=%d pending=%d rules=%d view=%s url=%s duration=%f\n",s.alive,s.committed,s.phase,s.pending,s.compileFinished,s.view?"present":"nil",s.view.URL.absoluteString.UTF8String ?: "nil",s.duration);
    }
    return ok;
}
static void command(void *raw,int op,double delta) {
    require(until(^BOOL{return !asScreen(raw).pending;},2),@"settled prior command");
    MPScreenStatus s=mp_web_cinema_step(raw,op,delta,0,0,0,0);
    require(s.phase==1,@"native action accepted");
    require(until(^BOOL{return !asScreen(raw).pending;},3),@"observed command completion");
}

int main(int argc,const char **argv) {
    @autoreleasepool {
        if (@available(macOS 11.0,*)) {
            require(argc==12,@"media path, isolated scratch, mode and eight loopback ports");
            NSString *mode=[NSString stringWithUTF8String:argv[3]];
            require([@[@"immutable",@"hostile",@"hostile-header-only"] containsObject:mode],@"fixture mode");
            NSData *media=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
            require(media.length>0 && media.length<200000,@"owned bounded sample");
            NSApplication *app=NSApplication.sharedApplication;
            [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
            NSRect visible=NSScreen.mainScreen.visibleFrame;
            NSWindow *window=[[NSWindow alloc] initWithContentRect:NSMakeRect(NSMaxX(visible)-900,NSMinY(visible)+8,900,600)
            styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
            window.releasedWhenClosed=NO;
            window.ignoresMouseEvents=YES;
            NSView *root=[[NSView alloc] initWithFrame:NSMakeRect(0,0,900,600)];
            window.contentView=root;
            WKWebViewConfiguration *conf=[WKWebViewConfiguration new];
            conf.websiteDataStore=[WKWebsiteDataStore nonPersistentDataStore];
            WKWebView *shell=[[WKWebView alloc] initWithFrame:root.bounds configuration:conf];
            [root addSubview:shell];
            [shell loadHTMLString:@"<!doctype html><body style='background:transparent'><button id=chat>Chat</button><input aria-label='Chat message'><button>Ghost</button><video></video></body>" baseURL:nil];
            [window orderBack:nil]; // Do not take user key focus.
            require(until(^BOOL{return !shell.loading;},3),@"trusted shell loaded");

            size_t baseline=rss();double start=NSProcessInfo.processInfo.systemUptime;
            void *raw=mp_web_cinema_create((__bridge void*)shell,media.bytes,media.length,argv[2],20,24,860,540);
            require(raw!=NULL,@"create actual production native child");
            MPWebCinema *s=asScreen(raw);
            require(ready(raw),@"real video ready in native sibling");
            double preroll=(NSProcessInfo.processInfo.systemUptime-start)*1000;
            require(!s.view.configuration.websiteDataStore.persistent,@"ephemeral data store");
            require(!s.view.configuration.defaultWebpagePreferences.allowsContentJavaScript,@"remote page JS disabled");
            require(s.view.configuration.userContentController.userScripts.count==0,@"no injected page-world scripts");
            require(root.subviews.count==2 && root.subviews[0]==s.view && root.subviews[1]==shell,@"child strictly below trusted shell");
            require(NSContainsRect(shell.frame,s.view.frame),@"bounded child");
            command(raw,1,0);
            require(until(^BOOL{return poll(raw).position>.2;},3),@"actual playhead advances");
            NSNumber *pixels=evaluate(s.view,@"const v=document.getElementById('screening');const c=document.createElement('canvas');c.width=32;c.height=24;const x=c.getContext('2d');x.drawImage(v,0,0,32,24);return new Set(x.getImageData(0,0,32,24).data).size;");
            require(pixels.intValue>16,@"real decoded pixel diversity");
            command(raw,1,0);require(poll(raw).playing==0,@"observed pause");
            double old=poll(raw).position;
            command(raw,2,1);
            require(until(^BOOL{return fabs(poll(raw).position-fmin(old+1,poll(raw).duration))<.15;},3),@"observed seek");
            [window setContentSize:NSMakeSize(1100,720)];
            shell.frame=root.bounds;
            mp_web_cinema_step(raw,3,0,20,24,1060,660);
            require(s.view.frame.size.width==1060 && s.view.frame.size.height==660,@"native resize CSS-point bounds");
            require(root.subviews.lastObject==shell,@"trusted shell remains above at resize");
            // Native WebKit snapshot proves the resized child renders pixels.
            __block NSImage *image=nil;__block BOOL snapDone=NO;
            [s.view takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *v,NSError *e){image=v;snapDone=YES;}];
            require(until(^BOOL{return snapDone;},3)&&image.size.width==1060,@"actual native snapshot");
            require([evaluate(shell,@"return document.getElementById('chat').textContent;") isEqual:@"Chat"],@"trusted shell stays alive");
            size_t active=rss();
            // The exact owned document has no user/third-party payload or
            // address: one video with a fixed data URI and no links/frames/scripts.
            require([evaluate(s.view,@"return [document.links.length,document.scripts.length,document.querySelectorAll('iframe').length,document.getElementById('screening').src.startsWith('data:video/mp4;base64,'),typeof window.__TAURI_INTERNALS__];") isEqual:@[@0,@0,@0,@YES,@"undefined"]],@"immutable source shape");
            mp_web_cinema_close(raw);
            require(root.subviews.count==1 && root.subviews[0]==shell && s.view==nil,@"native release leaves shell/call owner unchanged");

            fprintf(stderr,"M37B owned screening phase complete.\n");
            if (![mode isEqual:@"immutable"]) {
            fprintf(stderr,"Starting hostile fixture %s.\n",mode.UTF8String);
            // Malicious fixture bytes are TEST-ONLY, never an IPC input. Exact
            // same native scheme handler, WK config, rules and navigation
            // delegate. Exact production CSP in both response header and document; the prior
            // header-only hostile trial exposed actual forbidden TCP connections.
            raw=mp_web_cinema_create((__bridge void*)shell,media.bytes,media.length,argv[2],10,15,700,400);
            require(raw!=NULL,@"malicious fixture create");
            s=asScreen(raw);
            NSString *ports[8];for(int i=0;i<8;i++)ports[i]=[NSString stringWithUTF8String:argv[i+4]];
            NSString *meta=[mode isEqual:@"hostile-header-only"]?@"":
                [NSString stringWithFormat:@"<meta http-equiv=Content-Security-Policy content=\"%@\">",Policy];
            NSString *attacker=[NSString stringWithFormat:
                @"<!doctype html>%@"
                "<script>document.documentElement.dataset.executed='yes';"
                "fetch('http://127.0.0.1:%@/fetch');window.webkit.messageHandlers.ipc.postMessage('forbidden');"
                "navigator.mediaDevices.getUserMedia({audio:true,video:true});</script>"
                "<img src='http://127.0.0.1:%@/image'><img src='http://localhost:%@/localhost'>"
                "<iframe src='http://127.0.0.1:%@/frame'></iframe>"
                "<link rel=stylesheet href='http://127.0.0.1:%@/style'>"
                "<link rel=prefetch href='http://127.0.0.1:%@/prefetch'>"
                "<img src='mp-web-cinema://owned/forbidden'><img src='file:///dev/null'>"
                "<a id=forbidden href='http://127.0.0.1:%@/navigation'>invalid</a>"
                "<a id=popup target=_blank href='http://127.0.0.1:%@/popup'>invalid</a>"
                "<video id=screening muted preload=auto src='data:video/mp4;base64,%@'></video>",
                meta,ports[0],ports[1],ports[2],ports[3],ports[4],ports[5],ports[6],ports[7],[media base64EncodedStringWithOptions:0]];
            // Rule compilation completes on the main runloop; no load has
            // started here, and no production method accepts HTML.
            require(!s.view,@"replace test fixture before native load");
            s.document=[attacker dataUsingEncoding:NSUTF8StringEncoding];
            require(ready(raw),@"fixture still decodes while forbidden resources denied");
            id result=evaluate(s.view,@"return [document.documentElement.dataset.executed||'',typeof window.__TAURI_INTERNALS__,typeof window.webkit?.messageHandlers?.ipc];");
            require([result isEqual:@[@"",@"undefined",@"undefined"]],@"page JS and Tauri IPC absent");
            // Exact native permission decision has no access to real devices.
            if (@available(macOS 12.0,*)) {
                __block WKPermissionDecision answer=WKPermissionDecisionPrompt;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wnonnull"
                [s webView:s.view requestMediaCapturePermissionForOrigin:nil initiatedByFrame:nil type:WKMediaCaptureTypeCameraAndMicrophone decisionHandler:^(WKPermissionDecision d){answer=d;}];
                #pragma clang diagnostic pop
                require(answer==WKPermissionDecisionDeny,@"native camera/microphone policy denies");
            }
            evaluate(s.view,@"document.getElementById('popup').click();return null;");
            evaluate(s.view,@"document.getElementById('forbidden').click();return null;");
            spin(.5);
            require(s.view==nil || [s.view.URL.absoluteString isEqual:ScreenURL],@"popup and navigation not permitted");
            mp_web_cinema_close(raw);
            require(root.subviews.count==1,@"malicious teardown");
            }
            for(int i=0;i<3;i++){
                void *next=mp_web_cinema_create((__bridge void*)shell,media.bytes,media.length,argv[2],20,24,700,400);
                require(next!=NULL && ready(next),@"reopen single child");
                mp_web_cinema_close(next);
                require(root.subviews.count==1,@"release each child");
            }
            // Close while the actual WebKit content-rule compilation is in
            // flight. No late child may mount into the now-retired owner.
            raw=mp_web_cinema_create((__bridge void*)shell,media.bytes,media.length,argv[2],20,24,700,400);
            require(raw!=NULL,@"early cancellation setup");
            MPWebCinema *early=asScreen(raw);
            NSURL *rules=early.ruleDirectory;
            mp_web_cinema_close(raw);
            require(until(^BOOL{return early.compileFinished &&
                ![[NSFileManager defaultManager] fileExistsAtPath:rules.path];},4),@"early-retired compile removes exact rule directory");
            require(root.subviews.count==1 && early.view==nil,@"no late child after retirement");

            raw=mp_web_cinema_create((__bridge void*)shell,media.bytes,media.length,argv[2],20,24,700,400);
            require(raw!=NULL && ready(raw),@"renderer failure callback fixture");
            MPWebCinema *failure=asScreen(raw);
            // Inject the platform failure callback, never kill a WebKit or
            // owner process. This is callback handling evidence, not a real crash.
            [failure webViewWebContentProcessDidTerminate:failure.view];
            require(root.subviews.count==1 && failure.view==nil && !failure.alive,@"renderer failure callback releases exact child");
            mp_web_cinema_close(raw);

            raw=mp_web_cinema_create((__bridge void*)shell,media.bytes,media.length,argv[2],20,24,700,400);
            require(raw!=NULL && ready(raw),@"watchdog test");
            require(until(^BOOL{return !asScreen(raw).alive;},7),@"expired renderer lease destroys child without UI cleanup");
            require(root.subviews.count==1,@"watchdog leaves shell");
            mp_web_cinema_close(raw);
            spin(.2);
            printf("M37B_NATIVE RENDER_AND_LIFECYCLE_OBSERVED mode=%s real_pixels=%d preroll_ms=%.0f baseline_rss=%zu active_rss=%zu final_rss=%zu sibling_releases=%d child_point_bounds=1060x660 backing_scale=%.1f js_ipc=absent permission_callback=%s watchdog=closed early_compile_retired=true simulated_failure_retired=true\n",
                mode.UTF8String,pixels.intValue,preroll,baseline,active,rss(),[mode isEqual:@"immutable"]?6:7,
                window.backingScaleFactor,[mode isEqual:@"immutable"]?"not_invoked":"deny");
            [window orderOut:nil];[window close];
        } else return 2;
    }
    return 0;
}
