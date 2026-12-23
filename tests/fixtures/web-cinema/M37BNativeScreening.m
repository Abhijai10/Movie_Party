// TEST ONLY: rejected M37B native isolation candidate. Not linked into Movie Party.
// The child is an ordinary WKWebView, not a Tauri/Wry webview. It cannot
// inherit the shell's IPC handler, scripts, storage or capability identity.
// M37B intentionally serves only the repo-owned, inert offline screening.
// A networked site must not be enabled until a real subresource boundary exists.
#import <AppKit/AppKit.h>
#import <WebKit/WebKit.h>
#include <stdint.h>
#include <stdbool.h>
#include <math.h>
#ifdef MP_WEB_CINEMA_FIXTURE
#define TRACE(msg,...) fprintf(stderr,msg "\n", ##__VA_ARGS__)
#else
#define TRACE(msg,...) do {} while(0)
#endif

static NSString *const ScreenURL = @"mp-web-cinema://owned/screening";
static NSString *const Policy = @"default-src 'none'; media-src data:; style-src 'unsafe-inline'; "
    "script-src 'none'; connect-src 'none'; frame-src 'none'; object-src 'none'; "
    "base-uri 'none'; form-action 'none'";
// Defense in depth: block every resource URL, then exempt only the exact
// synthetic document and in-memory media. This is not a hostname allowlist.
static NSString *const Rules = @"[{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"block\"}},"
    "{\"trigger\":{\"url-filter\":\"^mp-web-cinema://owned/screening$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
    "{\"trigger\":{\"url-filter\":\"^data:video/mp4;base64,\"},\"action\":{\"type\":\"ignore-previous-rules\"}}]";

typedef struct {
    int32_t phase; // -1 failed/retired, 0 preparing, 1 observed media
    int32_t playing, pending;
    double position, duration;
} MPScreenStatus;

@interface MPWebCinema : NSObject <WKNavigationDelegate, WKUIDelegate, WKURLSchemeHandler>
@property(nonatomic, strong) WKWebView *view;
@property(nonatomic, weak) WKWebView *host;
@property(nonatomic, strong) id originalBackground;
@property(nonatomic, strong) NSData *document;
@property(nonatomic, strong) NSURL *ruleDirectory;
@property(nonatomic, strong) WKContentRuleListStore *ruleStore;
@property(nonatomic, strong) NSTimer *expiry;
@property(nonatomic) NSRect bounds;
@property(nonatomic) BOOL alive, committed, pending, shown, compileFinished;
@property(nonatomic) int32_t phase, playing;
@property(nonatomic) double position, duration;
@property(nonatomic) NSTimeInterval until;
-(void)close;
-(void)layout;
-(void)refresh:(int32_t)operation delta:(double)delta;
@end

@implementation MPWebCinema
-(void)layout {
    if (!_alive || !_view || !_host.superview) return;
    // Convert CSS points in the main WKWebView's coordinate space to its
    // actual native sibling coordinates; no assumption about Retina scale
    // or whether the AppKit parent is flipped.
    NSRect hostBounds = _host.bounds;
    NSRect css = _bounds;
    if (![_host isFlipped]) css.origin.y = NSHeight(hostBounds)-NSMaxY(css);
    css.origin.x += NSMinX(hostBounds);
    css.origin.y += NSMinY(hostBounds);
    NSRect visible = NSIntersectionRect(css,hostBounds);
    if (NSIsEmptyRect(visible)) {_view.hidden=YES;return;}
    _view.frame=[_host convertRect:visible toView:_host.superview];
    _view.hidden=NO; // opaque trusted shell hides preroll, not the decoder
}
-(void)close {
    if (!_alive) return;
    _alive=NO; _phase=-1; _playing=0; _pending=NO;
    [_expiry invalidate]; _expiry=nil;
    [_view stopLoading];
    _view.navigationDelegate=nil; _view.UIDelegate=nil;
    [_view removeFromSuperview]; _view=nil;
    // Restore only the shell view whose background was changed by us.
    if (_shown && _host) {
        @try { [_host setValue:_originalBackground forKey:@"drawsBackground"]; }
        @catch (__unused NSException *e) {}
    }
    _shown=NO; _document=nil;
    if (_compileFinished && _ruleDirectory)
        [[NSFileManager defaultManager] removeItemAtURL:_ruleDirectory error:NULL];
}
-(void)webView:(WKWebView *)view decidePolicyForNavigationAction:(WKNavigationAction *)action
   decisionHandler:(void (^)(WKNavigationActionPolicy))decision {
    BOOL exact=_alive && !_committed && view==_view && action.targetFrame.isMainFrame
        && [action.request.URL.absoluteString isEqualToString:ScreenURL]
        && [action.request.HTTPMethod isEqualToString:@"GET"];
    TRACE("navigation allow=%d main=%d",exact,action.targetFrame.isMainFrame);
    decision(exact ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}
-(void)webView:(WKWebView *)view decidePolicyForNavigationResponse:(WKNavigationResponse *)response
   decisionHandler:(void (^)(WKNavigationResponsePolicy))decision {
    BOOL exact=_alive && view==_view && response.isForMainFrame
        && [response.response.URL.absoluteString isEqualToString:ScreenURL]
        && [response.response.MIMEType isEqualToString:@"text/html"] && response.canShowMIMEType;
    TRACE("response allow=%d main=%d show=%d mime=%s",exact,response.isForMainFrame,response.canShowMIMEType,response.response.MIMEType.UTF8String);
    decision(exact ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}
-(WKWebView *)webView:(WKWebView *)view createWebViewWithConfiguration:(WKWebViewConfiguration *)config
   forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features { return nil; }
-(void)webView:(WKWebView *)view didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
   completionHandler:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))completion {
    completion(NSURLSessionAuthChallengeCancelAuthenticationChallenge,nil);
}
-(void)webView:(WKWebView *)view requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
   initiatedByFrame:(WKFrameInfo *)frame type:(WKMediaCaptureType)type
   decisionHandler:(void (^)(WKPermissionDecision))decision API_AVAILABLE(macos(12.0)) {
    decision(WKPermissionDecisionDeny);
}
-(void)webView:(WKWebView *)view didCommitNavigation:(WKNavigation *)navigation {
    if (!_alive || view!=_view || ![view.URL.absoluteString isEqualToString:ScreenURL]) { [self close]; return; }
    TRACE("commit");
    _committed=YES;
}
-(void)webView:(WKWebView *)view didFinishNavigation:(WKNavigation *)navigation { [self refresh:0 delta:0]; }
-(void)webViewWebContentProcessDidTerminate:(WKWebView *)view { [self close]; }
-(void)webView:(WKWebView *)view didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error { TRACE("navigation failure %s",error.localizedDescription.UTF8String); [self close]; }
-(void)webView:(WKWebView *)view didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error { TRACE("navigation failure %s",error.localizedDescription.UTF8String); [self close]; }

-(void)webView:(WKWebView *)view startURLSchemeTask:(id<WKURLSchemeTask>)task {
    // No bridge, no file read, no arbitrary path/query/origin/network access.
    TRACE("scheme handler");
    if (!_alive || view!=_view || ![task.request.URL.absoluteString isEqualToString:ScreenURL]
        || ![task.request.HTTPMethod isEqualToString:@"GET"] || !_document) {
        [task didFailWithError:[NSError errorWithDomain:@"MovieParty.WebCinema" code:1 userInfo:nil]]; return;
    }
    NSHTTPURLResponse *response=[[NSHTTPURLResponse alloc] initWithURL:task.request.URL
        statusCode:200 HTTPVersion:@"HTTP/1.1" headerFields:@{
        @"Content-Type":@"text/html; charset=utf-8", @"Content-Security-Policy":Policy,
        @"X-Content-Type-Options":@"nosniff", @"Cache-Control":@"no-store",
        @"Permissions-Policy":@"camera=(), microphone=(), geolocation=()"}];
    [task didReceiveResponse:response];
    [task didReceiveData:_document];
    [task didFinish];
    TRACE("scheme finish");
}
-(void)webView:(WKWebView *)view stopURLSchemeTask:(id<WKURLSchemeTask>)task {}

-(void)refresh:(int32_t)operation delta:(double)delta {
    if (!_alive || !_committed || !_view || _pending) return;
    if (@available(macOS 11.0,*)) {
        if (![_view.URL.absoluteString isEqualToString:ScreenURL]) {[self close];return;}
        _pending=YES;
        // Only a fixed app-owned function in a distinct content world. The
        // untrusted page cannot call it. No interpolated script or arbitrary
        // evaluation API; typed arguments bound at the native command edge.
        NSString *body=@"if(location.href!=='mp-web-cinema://owned/screening')return null;"
          "const v=document.getElementById('screening');if(!(v instanceof HTMLVideoElement))return null;"
          "if(op===1){if(v.paused){try{await v.play()}catch(e){}}else v.pause()}"
          "if(op===2&&Number.isFinite(v.duration))v.currentTime=Math.max(0,Math.min(v.duration,v.currentTime+delta));"
          "return [v.readyState,v.paused?0:1,v.currentTime,Number.isFinite(v.duration)?v.duration:0];";
        WKWebView *exact=_view;
        __weak MPWebCinema *weak=self;
        [exact callAsyncJavaScript:body arguments:@{@"op":@(operation),@"delta":@(delta)}
          inFrame:nil inContentWorld:[WKContentWorld worldWithName:@"mp-owned-screening"]
          completionHandler:^(id value,NSError *error){
            MPWebCinema *s=weak;
            if (!s || !s.alive || s.view!=exact) return;
            s.pending=NO;
            if (error) {TRACE("observe failure %s",error.localizedDescription.UTF8String);}
            if (error || ![exact.URL.absoluteString isEqualToString:ScreenURL]
                || ![value isKindOfClass:NSArray.class] || [value count]!=4) {[s close];return;}
            NSArray *a=value;
            for (id n in a) if (![n isKindOfClass:NSNumber.class] || !isfinite([n doubleValue])) {[s close];return;}
            double duration=[a[3] doubleValue], position=[a[2] doubleValue];
            if (duration<0 || duration>60 || position<0 || position>duration+1) {[s close];return;}
            s.playing=[a[1] intValue]==1; s.position=position; s.duration=duration;
            if ([a[0] intValue]>=2 && duration>0) {
                s.phase=1;
                if (!s.shown) {
                    // The main shell retains all pointer/keyboard input and
                    // draws overlays above this single bounded native sibling.
                    @try {
                        // Exact KVC key pinned Wry 0.58.2 uses when changing
                        // its background; restore the original value.
                        s.originalBackground=[s.host valueForKey:@"drawsBackground"];
                        if (!s.originalBackground) {[s close];return;}
                        [s.host setValue:@NO forKey:@"drawsBackground"];
                    }
                    @catch (NSException *e) {TRACE("host background unavailable");[s close];return;}
                    s.shown=YES; [s layout];
                }
            }
        }];
    } else [self close];
}
@end

bool mp_web_cinema_available(void) {
    if (@available(macOS 11.0,*)) return true;
    return false;
}
void *mp_web_cinema_create(void *host,const uint8_t *bytes,size_t count,
    const char *temp,double x,double y,double w,double h) {
    if (!NSThread.isMainThread || !mp_web_cinema_available() || !host || !bytes || !count || count>200000 || !temp)
        return NULL;
    if (@available(macOS 11.0,*)) {
        WKWebView *shell=(__bridge WKWebView *)host;
        if (![shell isKindOfClass:WKWebView.class] || !shell.superview) return NULL;
        MPWebCinema *s=[MPWebCinema new]; s.host=shell; s.alive=YES;
        s.bounds=NSMakeRect(x,y,w,h);
        NSData *media=[NSData dataWithBytes:bytes length:count];
        NSString *html=[NSString stringWithFormat:@"<!doctype html><meta charset=utf-8>"
            "<meta http-equiv=Content-Security-Policy content=\"%@\">"
            "<style>html,body{margin:0;width:100%%;height:100%%;background:#05050b}"
            "video{width:100%%;height:100%%;object-fit:contain}</style>"
            "<video id=screening playsinline muted preload=auto src=\"data:video/mp4;base64,%@\"></video>",
            Policy,[media base64EncodedStringWithOptions:0]];
        s.document=[html dataUsingEncoding:NSUTF8StringEncoding];
        NSString *path=[NSString stringWithUTF8String:temp];
        if (!path) return NULL;
        s.ruleDirectory=[NSURL fileURLWithPath:[path stringByAppendingPathComponent:
            [@"mp-web-cinema-" stringByAppendingString:NSUUID.UUID.UUIDString]] isDirectory:YES];
        NSError *directoryError=nil;
        if (![[NSFileManager defaultManager] createDirectoryAtURL:s.ruleDirectory withIntermediateDirectories:NO
            attributes:@{NSFilePosixPermissions:@0700} error:&directoryError]) return NULL;
        s.ruleStore=[WKContentRuleListStore storeWithURL:s.ruleDirectory];
        if (!s.ruleStore) {s.compileFinished=YES;[s close];return NULL;}
        s.until=NSProcessInfo.processInfo.systemUptime+8;
        __weak MPWebCinema *weak=s;
        s.expiry=[NSTimer scheduledTimerWithTimeInterval:0.5 repeats:YES block:^(NSTimer *timer){
            MPWebCinema *v=weak;
            if (!v || !v.alive || NSProcessInfo.processInfo.systemUptime>v.until) {
                [v close]; [timer invalidate];
            }
        }];
        [s.ruleStore compileContentRuleListForIdentifier:@"mp-owned-offline-v1" encodedContentRuleList:Rules
          completionHandler:^(WKContentRuleList *rules,NSError *error){
            // Retain until compilation returns so cleanup can remove the
            // exact scratch directory even if the owner closed during setup.
            s.compileFinished=YES;
            if (!s.alive) {[[NSFileManager defaultManager] removeItemAtURL:s.ruleDirectory error:NULL];return;}
            if (!rules || error || !s.host.superview) {TRACE("rule compile failure %s",error.localizedDescription.UTF8String);[s close];return;}
            TRACE("rules ready");
            WKWebViewConfiguration *config=[WKWebViewConfiguration new];
            config.websiteDataStore=[WKWebsiteDataStore nonPersistentDataStore];
            config.userContentController=[WKUserContentController new];
            [config.userContentController addContentRuleList:rules];
            config.defaultWebpagePreferences.allowsContentJavaScript=NO;
            config.mediaTypesRequiringUserActionForPlayback=WKAudiovisualMediaTypeNone;
            [config setURLSchemeHandler:s forURLScheme:@"mp-web-cinema"];
            s.view=[[WKWebView alloc] initWithFrame:NSZeroRect configuration:config];
            s.view.navigationDelegate=s; s.view.UIDelegate=s;
            s.view.allowsBackForwardNavigationGestures=NO;
            s.view.hidden=YES;
            [s.host.superview addSubview:s.view positioned:NSWindowBelow relativeTo:s.host];
            [s layout];
            [s.view loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:ScreenURL]]];
        }];
        return (__bridge_retained void *)s;
    }
    return NULL;
}
MPScreenStatus mp_web_cinema_step(void *raw,int32_t op,double delta,double x,double y,double w,double h) {
    MPScreenStatus failed={.phase=-1};
    if (!NSThread.isMainThread || !raw) return failed;
    MPWebCinema *s=(__bridge MPWebCinema *)raw;
    if (!s.alive) return failed;
    s.until=NSProcessInfo.processInfo.systemUptime+5;
    if (op==3) {s.bounds=NSMakeRect(x,y,w,h);[s layout];}
    if ((op==1 || op==2) && s.pending) return (MPScreenStatus){.phase=-2};
    MPScreenStatus current={.phase=s.phase,.playing=s.playing,.pending=s.pending,.position=s.position,.duration=s.duration};
    [s refresh:op==3?0:op delta:delta];
    // Polling must not make all controls appear permanently pending.
    if (op==1 || op==2) current.pending=s.pending;
    return current;
}
void mp_web_cinema_close(void *raw) {
    if (!raw || !NSThread.isMainThread) return;
    MPWebCinema *s=CFBridgingRelease(raw); [s close];
}
