#import <QuartzCore/QuartzCore.h>
#import <UIKit/UIKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <WebKit/WebKit.h>
#import <math.h>
#import <stdlib.h>
#import <string.h>

#import "FolioIosBridge.h"

#pragma mark - UTF-16 / Unicode scalar helpers

static NSUInteger folio_count_unicode_scalars(NSString *str, NSRange range) {
    NSUInteger len = str.length;
    if (range.location >= len || range.length == 0) {
        return 0;
    }
    NSUInteger end = MIN(len, range.location + range.length);
    NSUInteger count = 0;
    NSUInteger idx = range.location;
    while (idx < end) {
        unichar ch = [str characterAtIndex:idx];
        if (ch >= 0xD800 && ch <= 0xDBFF && (idx + 1) < end) {
            unichar low = [str characterAtIndex:(idx + 1)];
            if (low >= 0xDC00 && low <= 0xDFFF) {
                idx += 2;
                count += 1;
                continue;
            }
        }
        idx += 1;
        count += 1;
    }
    return count;
}

static NSUInteger folio_utf8_byte_offset(NSString *str, NSUInteger utf16Offset) {
    NSUInteger clamped = MIN(utf16Offset, str.length);
    if (clamped == 0) {
        return 0;
    }
    NSString *prefix = [str substringToIndex:clamped];
    return [prefix lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
}

static NSRange folio_clamp_range(NSRange range, NSUInteger maxLen) {
    NSUInteger loc = MIN(range.location, maxLen);
    NSUInteger len = MIN(range.length, maxLen - loc);
    return NSMakeRange(loc, len);
}

static UIColor * _Nullable folio_color_from_hex(NSString * _Nullable raw) {
    if (raw.length == 0) {
        return nil;
    }
    NSString *hex = [raw stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
    if ([hex hasPrefix:@"#"]) {
        hex = [hex substringFromIndex:1];
    }
    if (hex.length != 6) {
        return nil;
    }
    unsigned int rgb = 0;
    NSScanner *scanner = [NSScanner scannerWithString:hex];
    if (![scanner scanHexInt:&rgb] || !scanner.isAtEnd) {
        return nil;
    }
    return [UIColor colorWithRed:((CGFloat)((rgb >> 16) & 0xFF)) / 255.0
                           green:((CGFloat)((rgb >> 8) & 0xFF)) / 255.0
                            blue:((CGFloat)(rgb & 0xFF)) / 255.0
                           alpha:1.0];
}

static BOOL folio_is_winit_window(UIWindow * _Nullable win) {
    if (!win) {
        return NO;
    }
    return [NSStringFromClass([win class]) isEqualToString:@"WinitUIWindow"];
}

static UIWindow * _Nullable folio_find_host_window(void) {
    UIApplication *app = [UIApplication sharedApplication];
    if (!app) {
        return nil;
    }
    for (UIScene *scene in app.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        UIWindowScene *windowScene = (UIWindowScene *)scene;
        for (UIWindow *win in windowScene.windows) {
            if (folio_is_winit_window(win) && win.rootViewController.view != nil) {
                return win;
            }
        }
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    for (UIWindow *win in app.windows) {
        if (folio_is_winit_window(win) && win.rootViewController.view != nil) {
            return win;
        }
    }
    for (UIScene *scene in app.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) {
            continue;
        }
        UIWindowScene *windowScene = (UIWindowScene *)scene;
        for (UIWindow *win in windowScene.windows) {
            if (win.isKeyWindow && win.rootViewController.view != nil) {
                return win;
            }
        }
        for (UIWindow *win in windowScene.windows) {
            if (win.rootViewController.view != nil) {
                return win;
            }
        }
    }
    for (UIWindow *win in app.windows) {
        if (win.isKeyWindow && win.rootViewController.view != nil) {
            return win;
        }
    }
    UIWindow *keyWin = app.keyWindow;
    if (keyWin.rootViewController.view != nil) {
        return keyWin;
    }
    return app.windows.firstObject;
#pragma clang diagnostic pop
}

static UIViewController * _Nullable folio_top_presenter(UIWindow * _Nullable window) {
    UIViewController *vc = window.rootViewController;
    while (vc.presentedViewController != nil && !vc.presentedViewController.isBeingDismissed) {
        vc = vc.presentedViewController;
    }
    return vc;
}

static BOOL folio_is_oauth_callback_scheme(NSString * _Nullable scheme) {
    if (scheme.length == 0) {
        return NO;
    }
    return ([scheme caseInsensitiveCompare:@"io.github.alexispurslane"] == NSOrderedSame) ||
           ([scheme caseInsensitiveCompare:@"folio"] == NSOrderedSame);
}

#pragma mark - FolioTextPosition & FolioTextRange

@interface FolioTextPosition : UITextPosition <NSCopying>
@property (nonatomic, readonly) NSUInteger index;
+ (instancetype)positionWithIndex:(NSUInteger)index;
@end

@implementation FolioTextPosition

+ (instancetype)positionWithIndex:(NSUInteger)index {
    FolioTextPosition *pos = [[self alloc] init];
    pos->_index = index;
    return pos;
}

- (id)copyWithZone:(NSZone *)zone {
    (void)zone;
    return self;
}

- (BOOL)isEqual:(id)object {
    if (self == object) {
        return YES;
    }
    if (![object isKindOfClass:[FolioTextPosition class]]) {
        return NO;
    }
    return self.index == ((FolioTextPosition *)object).index;
}

- (NSUInteger)hash {
    return self.index;
}

@end

@interface FolioTextRange : UITextRange <NSCopying>
@property (nonatomic, readonly) NSRange range;
+ (instancetype)rangeWithNSRange:(NSRange)range;
@end

@implementation FolioTextRange

+ (instancetype)rangeWithNSRange:(NSRange)range {
    FolioTextRange *r = [[self alloc] init];
    r->_range = range;
    return r;
}

- (id)copyWithZone:(NSZone *)zone {
    (void)zone;
    return self;
}

- (UITextPosition *)start {
    return [FolioTextPosition positionWithIndex:self.range.location];
}

- (UITextPosition *)end {
    return [FolioTextPosition positionWithIndex:NSMaxRange(self.range)];
}

- (BOOL)isEmpty {
    return self.range.length == 0;
}

- (BOOL)isEqual:(id)object {
    if (self == object) {
        return YES;
    }
    if (![object isKindOfClass:[FolioTextRange class]]) {
        return NO;
    }
    return NSEqualRanges(self.range, ((FolioTextRange *)object).range);
}

- (NSUInteger)hash {
    return self.range.location ^ (self.range.length << 16);
}

@end

#pragma mark - FolioOAuthSheetViewController

/// Modal `WKWebView` sheet dedicated strictly to OAuth sign-in (Mozilla Accounts FxA).
@interface FolioOAuthSheetViewController : UIViewController <WKNavigationDelegate, UIAdaptivePresentationControllerDelegate>
@property (nonatomic, copy, nullable) void (^onCallbackUrl)(NSString *callbackUrl);
@property (nonatomic, copy, nullable) void (^onCancelled)(void);
- (instancetype)initWithAuthURL:(NSURL *)authURL redirectPrefix:(NSString *)redirectPrefix;
@end

@implementation FolioOAuthSheetViewController {
    NSURL *_authURL;
    NSString *_redirectPrefix;
    WKWebView * _Nullable _webView;
    BOOL _delivered;
    BOOL _cancelNotified;
}

- (instancetype)initWithAuthURL:(NSURL *)authURL redirectPrefix:(NSString *)redirectPrefix {
    self = [super initWithNibName:nil bundle:nil];
    if (self) {
        _authURL = authURL;
        _redirectPrefix = [redirectPrefix copy] ?: @"";
        _delivered = NO;
        _cancelNotified = NO;
    }
    return self;
}

- (void)dealloc {
    _webView.navigationDelegate = nil;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"Sign in to Mozilla Accounts";
    self.view.backgroundColor = [UIColor systemBackgroundColor];
    self.navigationItem.leftBarButtonItem =
        [[UIBarButtonItem alloc] initWithBarButtonSystemItem:UIBarButtonSystemItemCancel
                                                      target:self
                                                      action:@selector(handleCancelTapped:)];

    WKWebViewConfiguration *config = [[WKWebViewConfiguration alloc] init];
    WKWebView *webView = [[WKWebView alloc] initWithFrame:self.view.bounds configuration:config];
    webView.navigationDelegate = self;
    webView.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:webView];
    [NSLayoutConstraint activateConstraints:@[
        [webView.topAnchor constraintEqualToAnchor:self.view.safeAreaLayoutGuide.topAnchor],
        [webView.leadingAnchor constraintEqualToAnchor:self.view.leadingAnchor],
        [webView.trailingAnchor constraintEqualToAnchor:self.view.trailingAnchor],
        [webView.bottomAnchor constraintEqualToAnchor:self.view.bottomAnchor],
    ]];
    _webView = webView;

    if (_authURL != nil && [_authURL.scheme caseInsensitiveCompare:@"https"] == NSOrderedSame) {
        [webView loadRequest:[NSURLRequest requestWithURL:_authURL]];
    }
}

- (void)notifyCancelledIfNeeded {
    if (_delivered || _cancelNotified) {
        return;
    }
    _cancelNotified = YES;
    void (^onCancelled)(void) = self.onCancelled;
    self.onCancelled = nil;
    self.onCallbackUrl = nil;
    if (onCancelled) {
        onCancelled();
    }
}

- (void)handleCancelTapped:(nullable id)sender {
    (void)sender;
    [self notifyCancelledIfNeeded];
    [self dismissSheet];
}

- (void)presentationControllerDidDismiss:(UIPresentationController *)presentationController {
    (void)presentationController;
    [self notifyCancelledIfNeeded];
}

- (void)viewDidDisappear:(BOOL)animated {
    [super viewDidDisappear:animated];
    if (self.isBeingDismissed || self.navigationController.isBeingDismissed) {
        [self notifyCancelledIfNeeded];
    }
}

- (void)dismissSheet {
    UIViewController *presenter = self.navigationController.presentingViewController
        ?: self.presentingViewController;
    if (presenter != nil) {
        [presenter dismissViewControllerAnimated:YES completion:nil];
    }
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
    NSURL *url = navigationAction.request.URL;
    NSString *urlString = url.absoluteString ?: @"";
    NSString *scheme = url.scheme ?: @"";

    BOOL matchesPrefix = (_redirectPrefix.length > 0 && [urlString hasPrefix:_redirectPrefix]);
    BOOL matchesCustomScheme = folio_is_oauth_callback_scheme(scheme);
    if (matchesPrefix || matchesCustomScheme) {
        if (!_delivered) {
            _delivered = YES;
            void (^callback)(NSString *) = self.onCallbackUrl;
            self.onCallbackUrl = nil;
            self.onCancelled = nil;
            if (callback && urlString.length > 0) {
                callback(urlString);
            }
            [self dismissSheet];
        }
        decisionHandler(WKNavigationActionPolicyCancel);
        return;
    }

    if ([scheme caseInsensitiveCompare:@"https"] == NSOrderedSame) {
        decisionHandler(WKNavigationActionPolicyAllow);
        return;
    }

    BOOL isInitialAboutBlank =
        [urlString caseInsensitiveCompare:@"about:blank"] == NSOrderedSame &&
        (webView.URL == nil ||
         [webView.URL.absoluteString caseInsensitiveCompare:@"about:blank"] == NSOrderedSame);
    if (isInitialAboutBlank) {
        decisionHandler(WKNavigationActionPolicyAllow);
        return;
    }

    decisionHandler(WKNavigationActionPolicyCancel);
}

@end

#pragma mark - FolioLayoutObserverView

/// Transparent, non-interactive subview sized to `WinitUIView.bounds` so UIKit invokes
/// `-safeAreaInsetsDidChange`, `-layoutSubviews`, and appearance trait-change callbacks on
/// initial mount, rotation, iPad split resizes, and system Dark/Light mode switches.
@interface FolioLayoutObserverView : UIView
@property (nonatomic, copy, nullable) void (^onMetricsChanged)(void);
@property (nonatomic, copy, nullable) void (^onAppearanceChanged)(void);
@end

@implementation FolioLayoutObserverView

- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        self.userInteractionEnabled = NO;
        self.opaque = NO;
        self.backgroundColor = [UIColor clearColor];
        self.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        if (@available(iOS 17.0, *)) {
            (void)[self registerForTraitChanges:@[[UITraitUserInterfaceStyle class]]
                                     withAction:@selector(handleAppearanceTraitChange)];
        }
    }
    return self;
}

- (void)handleAppearanceTraitChange {
    if (self.onAppearanceChanged) {
        self.onAppearanceChanged();
    }
}

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
- (void)traitCollectionDidChange:(nullable UITraitCollection *)previousTraitCollection {
    [super traitCollectionDidChange:previousTraitCollection];
    if (previousTraitCollection == nil ||
        previousTraitCollection.userInterfaceStyle != self.traitCollection.userInterfaceStyle) {
        if (self.onAppearanceChanged) {
            self.onAppearanceChanged();
        }
    }
}
#pragma clang diagnostic pop

- (void)safeAreaInsetsDidChange {
    [super safeAreaInsetsDidChange];
    if (self.onMetricsChanged) {
        self.onMetricsChanged();
    }
}

- (void)layoutSubviews {
    [super layoutSubviews];
    if (self.onMetricsChanged) {
        self.onMetricsChanged();
    }
}

@end

#pragma mark - FolioBridgeUndoManager

/// Thin `NSUndoManager` proxy that delegates Undo/Redo availability and execution to Rust.
@interface FolioBridgeUndoManager : NSUndoManager
@property (nonatomic, assign) BOOL rustCanUndo;
@property (nonatomic, assign) BOOL rustCanRedo;
@property (nonatomic, copy, nullable) void (^onUndoRequested)(void);
@property (nonatomic, copy, nullable) void (^onRedoRequested)(void);
@end

@implementation FolioBridgeUndoManager

- (BOOL)canUndo {
    return self.rustCanUndo;
}

- (BOOL)canRedo {
    return self.rustCanRedo;
}

- (void)undo {
    if (!self.rustCanUndo) {
        return;
    }
    if (self.onUndoRequested) {
        self.onUndoRequested();
    }
}

- (void)redo {
    if (!self.rustCanRedo) {
        return;
    }
    if (self.onRedoRequested) {
        self.onRedoRequested();
    }
}

- (NSString *)undoActionName {
    return @"Edit";
}

- (NSString *)redoActionName {
    return @"Edit";
}

- (NSString *)undoMenuItemTitle {
    return @"Undo";
}

- (NSString *)redoMenuItemTitle {
    return @"Redo";
}

@end

#pragma mark - FolioTextInputView

/// Transparent `UITextInput` proxy view placed at Folio's logical caret rectangle with
/// `userInteractionEnabled = NO` so 100% of touches fall straight through to `WinitUIView`.
@interface FolioTextInputView : UIView <UITextInput, UIKeyInput, UITextInputTraits>

@property (nonatomic, weak, nullable) UIView *hostWinitView;
@property (nonatomic, copy, nullable) void (^onRequestRedraw)(void);
@property (nonatomic, assign) int32_t imePurpose;
@property (nonatomic, assign) BOOL darkTheme;

@property (nullable, nonatomic, weak) id<UITextInputDelegate> inputDelegate;
@property (nullable, nonatomic, copy) NSDictionary<NSAttributedStringKey, id> *markedTextStyle;

- (void)applySurroundingActive:(BOOL)active
                          text:(NSString *)text
                   cursorUtf16:(NSUInteger)cursorUtf16
                   anchorUtf16:(NSUInteger)anchorUtf16
                  hasPrevBlock:(BOOL)hasPrevBlock;
- (void)hydrateFromRustSnapshotIfUnset;
- (void)setCanUndo:(BOOL)canUndo canRedo:(BOOL)canRedo;

@end

@implementation FolioTextInputView {
    BOOL _surroundingActive;
    BOOL _hasPrevBlock;
    BOOL _hasSyncedSurrounding;
    NSMutableString *_committedBuffer;
    /// Rust's authoritative UTF-16 selection range inside `_committedBuffer`.
    NSRange _rustSelection;
    /// UIKit's visible UTF-16 selection range inside `_committedBuffer` when not composing.
    NSRange _selectedRange;
    /// Active composition preedit text (`nil` when not composing), displayed over `_rustSelection`.
    NSString * _Nullable _markedText;
    /// Selection relative to `_markedText`.
    NSRange _markedSelectionInMarked;
    UITextInputStringTokenizer *_tokenizer;
    FolioBridgeUndoManager *_bridgeUndoManager;
}

- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (self) {
        self.userInteractionEnabled = NO;
        self.opaque = NO;
        self.backgroundColor = [UIColor clearColor];
        _committedBuffer = [[NSMutableString alloc] init];
        _rustSelection = NSMakeRange(0, 0);
        _selectedRange = NSMakeRange(0, 0);
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
        _imePurpose = 0;
        _tokenizer = [[UITextInputStringTokenizer alloc] initWithTextInput:self];
        _bridgeUndoManager = [[FolioBridgeUndoManager alloc] init];
        __weak typeof(self) weakSelf = self;
        _bridgeUndoManager.onUndoRequested = ^{
            [weakSelf triggerHostUndoRedo:NO];
        };
        _bridgeUndoManager.onRedoRequested = ^{
            [weakSelf triggerHostUndoRedo:YES];
        };
    }
    return self;
}

- (BOOL)canBecomeFirstResponder {
    return YES;
}

- (void)setCanUndo:(BOOL)canUndo canRedo:(BOOL)canRedo {
    _bridgeUndoManager.rustCanUndo = canUndo;
    _bridgeUndoManager.rustCanRedo = canRedo;
}

- (void)triggerHostUndoRedo:(BOOL)isRedo {
    [self clearMarkedPreeditAndNotifyRust];
    if (isRedo) {
        folio_ios_on_redo();
    } else {
        folio_ios_on_undo();
    }
    [self notifyRedraw];
}

- (nullable NSUndoManager *)undoManager {
    return _bridgeUndoManager;
}

- (UIEditingInteractionConfiguration)editingInteractionConfiguration {
    return UIEditingInteractionConfigurationDefault;
}

- (nullable NSArray<UIKeyCommand *> *)keyCommands {
    UIKeyCommand *undoCmd = [UIKeyCommand keyCommandWithInput:@"z"
                                                modifierFlags:UIKeyModifierCommand
                                                       action:@selector(folioHandleUndoKeyCommand:)];
    undoCmd.discoverabilityTitle = @"Undo";
    UIKeyCommand *redoCmd = [UIKeyCommand keyCommandWithInput:@"z"
                                                modifierFlags:(UIKeyModifierCommand | UIKeyModifierShift)
                                                       action:@selector(folioHandleRedoKeyCommand:)];
    redoCmd.discoverabilityTitle = @"Redo";
    if (@available(iOS 15.0, *)) {
        undoCmd.wantsPriorityOverSystemBehavior = YES;
        redoCmd.wantsPriorityOverSystemBehavior = YES;
    }
    return @[undoCmd, redoCmd];
}

- (BOOL)canPerformAction:(SEL)action withSender:(nullable id)sender {
    if (action == @selector(folioHandleUndoKeyCommand:)) {
        return _bridgeUndoManager.canUndo;
    }
    if (action == @selector(folioHandleRedoKeyCommand:)) {
        return _bridgeUndoManager.canRedo;
    }
    return [super canPerformAction:action withSender:sender];
}

- (void)folioHandleUndoKeyCommand:(nullable id)sender {
    (void)sender;
    [_bridgeUndoManager undo];
}

- (void)folioHandleRedoKeyCommand:(nullable id)sender {
    (void)sender;
    [_bridgeUndoManager redo];
}

- (void)notifyRedraw {
    if (self.onRequestRedraw) {
        self.onRequestRedraw();
    }
}

#pragma mark - Visible buffer projection

- (NSString *)visibleText {
    if (_markedText == nil) {
        return _committedBuffer;
    }
    NSRange base = folio_clamp_range(_rustSelection, _committedBuffer.length);
    NSMutableString *vis = [NSMutableString stringWithCapacity:_committedBuffer.length - base.length + _markedText.length];
    [vis appendString:[_committedBuffer substringToIndex:base.location]];
    [vis appendString:_markedText];
    [vis appendString:[_committedBuffer substringFromIndex:NSMaxRange(base)]];
    return vis;
}

- (NSUInteger)visibleLength {
    if (_markedText == nil) {
        return _committedBuffer.length;
    }
    NSRange base = folio_clamp_range(_rustSelection, _committedBuffer.length);
    return _committedBuffer.length - base.length + _markedText.length;
}

- (NSRange)visibleMarkedRange {
    if (_markedText == nil) {
        return NSMakeRange(NSNotFound, 0);
    }
    NSRange base = folio_clamp_range(_rustSelection, _committedBuffer.length);
    return NSMakeRange(base.location, _markedText.length);
}

- (NSRange)visibleSelectedRange {
    if (_markedText == nil) {
        return folio_clamp_range(_selectedRange, _committedBuffer.length);
    }
    NSRange base = folio_clamp_range(_rustSelection, _committedBuffer.length);
    NSRange rel = folio_clamp_range(_markedSelectionInMarked, _markedText.length);
    return NSMakeRange(base.location + rel.location, rel.length);
}

#pragma mark - External surrounding-text sync

- (void)applySurroundingActive:(BOOL)active
                          text:(NSString *)text
                   cursorUtf16:(NSUInteger)cursorUtf16
                   anchorUtf16:(NSUInteger)anchorUtf16
                  hasPrevBlock:(BOOL)hasPrevBlock {
    _hasSyncedSurrounding = YES;

    if (!active) {
        BOOL changed = _surroundingActive || _hasPrevBlock || _committedBuffer.length > 0 || _markedText != nil;
        if (!changed) {
            return;
        }
        [self.inputDelegate textWillChange:self];
        [self.inputDelegate selectionWillChange:self];
        _surroundingActive = NO;
        _hasPrevBlock = NO;
        [_committedBuffer setString:@""];
        _rustSelection = NSMakeRange(0, 0);
        _selectedRange = NSMakeRange(0, 0);
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
        [self.inputDelegate selectionDidChange:self];
        [self.inputDelegate textDidChange:self];
        return;
    }

    // Do not disrupt active CJK/dead-key composition mid-word when Rust echoes unchanged block text.
    if (_markedText != nil && _surroundingActive) {
        return;
    }

    NSString *safeText = text ?: @"";
    NSString *full = hasPrevBlock ? [@"\n" stringByAppendingString:safeText] : safeText;
    NSUInteger prefix = hasPrevBlock ? 1 : 0;
    NSUInteger lo = MIN(MIN(cursorUtf16, anchorUtf16) + prefix, full.length);
    NSUInteger hi = MIN(MAX(cursorUtf16, anchorUtf16) + prefix, full.length);
    NSRange newSel = NSMakeRange(lo, hi - lo);

    BOOL textChanged = (!_surroundingActive) || (_hasPrevBlock != hasPrevBlock) || ![_committedBuffer isEqualToString:full];
    BOOL selChanged = !NSEqualRanges(_rustSelection, newSel) || !NSEqualRanges(_selectedRange, newSel);

    // Suppress delegate notifications when Rust's echo matches our optimistic state so iOS
    // keeps its autocorrect and predictive-text context intact mid-word.
    if (!textChanged && !selChanged) {
        return;
    }

    if (textChanged) {
        [self.inputDelegate textWillChange:self];
    }
    if (selChanged) {
        [self.inputDelegate selectionWillChange:self];
    }

    _surroundingActive = YES;
    _hasPrevBlock = hasPrevBlock;
    [_committedBuffer setString:full];
    _rustSelection = newSel;
    _selectedRange = newSel;
    if (textChanged) {
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
    }

    if (selChanged) {
        [self.inputDelegate selectionDidChange:self];
    }
    if (textChanged) {
        [self.inputDelegate textDidChange:self];
    }
}

- (void)hydrateFromRustSnapshotIfUnset {
    if (_hasSyncedSurrounding) {
        return;
    }
    char *jsonPtr = folio_ios_get_surrounding_json();
    if (!jsonPtr) {
        return;
    }
    NSData *jsonData = [NSData dataWithBytes:jsonPtr length:strlen(jsonPtr)];
    folio_ios_free_rust_string(jsonPtr);
    if (jsonData.length == 0) {
        return;
    }
    id parsed = [NSJSONSerialization JSONObjectWithData:jsonData options:0 error:nil];
    if (![parsed isKindOfClass:[NSDictionary class]]) {
        return;
    }
    NSDictionary *dict = (NSDictionary *)parsed;
    BOOL active = [dict[@"active"] boolValue];
    NSString *text = [dict[@"text"] isKindOfClass:[NSString class]] ? dict[@"text"] : @"";
    NSUInteger cursorUtf16 = [dict[@"cursorUtf16"] unsignedIntegerValue];
    NSUInteger anchorUtf16 = [dict[@"anchorUtf16"] unsignedIntegerValue];
    BOOL hasPrevBlock = [dict[@"hasPrevBlock"] boolValue];
    [self applySurroundingActive:active
                            text:text
                     cursorUtf16:cursorUtf16
                     anchorUtf16:anchorUtf16
                    hasPrevBlock:hasPrevBlock];
}

#pragma mark - Surrounding-text commit engine

- (void)clearMarkedPreeditAndNotifyRust {
    if (_markedText != nil) {
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
        folio_ios_on_ime_preedit("", 0, 0);
    }
}

/// Applies an atomic replacement of `targetRange` (in `_committedBuffer` UTF-16 coordinates) with
/// `replacement` by computing exact Unicode scalar counts relative to `_rustSelection` and
/// updating `_committedBuffer`, `_rustSelection`, and `_selectedRange` optimistically.
- (void)commitSurroundingReplacementAtRange:(NSRange)rawTarget withText:(NSString *)rawText {
    NSString *text = rawText ?: @"";
    NSRange target = folio_clamp_range(rawTarget, _committedBuffer.length);

    if (_hasPrevBlock) {
        if (target.location == 0 && target.length == 1 && text.length == 0) {
            folio_ios_on_surrounding_merge_prev();
            [self notifyRedraw];
            return;
        }
        if (target.location == 0) {
            if (target.length > 0) {
                target.location = 1;
                target.length -= 1;
            } else {
                target.location = 1;
            }
        }
    }

    NSRange rustSel = folio_clamp_range(_rustSelection, _committedBuffer.length);
    if (_hasPrevBlock && rustSel.location == 0) {
        rustSel.location = 1;
        if (rustSel.length > 0 && NSMaxRange(rustSel) > _committedBuffer.length) {
            rustSel.length = _committedBuffer.length - rustSel.location;
        }
    }

    NSUInteger tStart = target.location;
    NSUInteger tEnd = NSMaxRange(target);
    NSUInteger selStart = rustSel.location;
    NSUInteger selEnd = NSMaxRange(rustSel);

    // Convex hull of `target` and `rustSel` covers both normal edits enclosing the caret/selection
    // and non-adjacent spellcheck/autocorrect replacements in one unified path.
    NSUInteger hullStart = MIN(tStart, selStart);
    NSUInteger hullEnd = MAX(tEnd, selEnd);

    NSUInteger deleteBeforeChars = folio_count_unicode_scalars(
        _committedBuffer,
        NSMakeRange(hullStart, selStart - hullStart)
    );
    NSUInteger deleteAfterChars = folio_count_unicode_scalars(
        _committedBuffer,
        NSMakeRange(selEnd, hullEnd - selEnd)
    );

    NSString *prefixPreserved = (tStart > hullStart)
        ? [_committedBuffer substringWithRange:NSMakeRange(hullStart, tStart - hullStart)]
        : @"";
    NSString *suffixPreserved = (hullEnd > tEnd)
        ? [_committedBuffer substringWithRange:NSMakeRange(tEnd, hullEnd - tEnd)]
        : @"";

    NSString *effectiveText = text;
    if (prefixPreserved.length > 0 || suffixPreserved.length > 0) {
        effectiveText = [NSString stringWithFormat:@"%@%@%@", prefixPreserved, text, suffixPreserved];
    }

    if (deleteBeforeChars == 0 && deleteAfterChars == 0 && [effectiveText isEqualToString:@"\n"]) {
        folio_ios_on_surrounding_insert_paragraph_break();
        NSString *tail = [_committedBuffer substringFromIndex:hullEnd];
        _hasPrevBlock = YES;
        [_committedBuffer setString:[@"\n" stringByAppendingString:tail]];
        _rustSelection = NSMakeRange(1, 0);
        _selectedRange = _rustSelection;
        [self notifyRedraw];
        return;
    }

    if ([effectiveText containsString:@"\n"]) {
        NSArray<NSString *> *segments = [effectiveText componentsSeparatedByString:@"\n"];
        NSString *tail = [_committedBuffer substringFromIndex:hullEnd];
        for (NSUInteger i = 0; i < segments.count; i++) {
            NSString *seg = segments[i];
            if (i == 0) {
                if (deleteBeforeChars > 0 || deleteAfterChars > 0 || seg.length > 0) {
                    folio_ios_on_surrounding_replace(deleteBeforeChars, deleteAfterChars, seg.UTF8String);
                }
            } else {
                folio_ios_on_surrounding_insert_paragraph_break();
                if (seg.length > 0) {
                    folio_ios_on_surrounding_replace(0, 0, seg.UTF8String);
                }
            }
        }
        NSString *lastSeg = segments.lastObject ?: @"";
        _hasPrevBlock = YES;
        [_committedBuffer setString:[NSString stringWithFormat:@"\n%@%@", lastSeg, tail]];
        _rustSelection = NSMakeRange(1 + lastSeg.length, 0);
        _selectedRange = _rustSelection;
        [self notifyRedraw];
        return;
    }

    if (deleteBeforeChars == 0 && deleteAfterChars == 0 && rustSel.length == 0 && effectiveText.length == 0) {
        return;
    }

    folio_ios_on_surrounding_replace(deleteBeforeChars, deleteAfterChars, effectiveText.UTF8String);
    [_committedBuffer replaceCharactersInRange:NSMakeRange(hullStart, hullEnd - hullStart)
                                    withString:effectiveText];
    NSUInteger nextCaret = hullStart + effectiveText.length;
    _rustSelection = NSMakeRange(nextCaret, 0);
    _selectedRange = _rustSelection;
    [self notifyRedraw];
}

#pragma mark - UIKeyInput

- (BOOL)hasText {
    if (!_surroundingActive) {
        return YES;
    }
    return (_committedBuffer.length > 0) || (_markedText.length > 0);
}

- (void)insertText:(NSString *)text {
    NSString *safeText = text ?: @"";
    if (!_surroundingActive) {
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
        folio_ios_on_ime_preedit("", 0, 0);
        folio_ios_on_ime_commit(safeText.UTF8String);
        [self notifyRedraw];
        return;
    }

    [self clearMarkedPreeditAndNotifyRust];
    [self commitSurroundingReplacementAtRange:_selectedRange withText:safeText];
}

- (void)deleteBackward {
    if (_markedText != nil && _markedText.length > 0) {
        NSMutableString *updated = [_markedText mutableCopy];
        NSRange sel = folio_clamp_range(_markedSelectionInMarked, updated.length);
        if (sel.length > 0) {
            [updated deleteCharactersInRange:sel];
            sel = NSMakeRange(sel.location, 0);
        } else if (sel.location > 0) {
            NSRange grapheme = [updated rangeOfComposedCharacterSequenceAtIndex:(sel.location - 1)];
            [updated deleteCharactersInRange:grapheme];
            sel = NSMakeRange(grapheme.location, 0);
        }
        if (updated.length == 0) {
            _markedText = nil;
            _markedSelectionInMarked = NSMakeRange(0, 0);
            folio_ios_on_ime_preedit("", 0, 0);
        } else {
            _markedText = [updated copy];
            _markedSelectionInMarked = sel;
            intptr_t startUtf8 = (intptr_t)folio_utf8_byte_offset(_markedText, sel.location);
            intptr_t endUtf8 = (intptr_t)folio_utf8_byte_offset(_markedText, NSMaxRange(sel));
            folio_ios_on_ime_preedit(_markedText.UTF8String, startUtf8, endUtf8);
        }
        [self notifyRedraw];
        return;
    }

    if (!_surroundingActive) {
        UIView *winitView = self.hostWinitView;
        if (winitView != nil && [winitView conformsToProtocol:@protocol(UIKeyInput)]) {
            [(id<UIKeyInput>)winitView deleteBackward];
        }
        [self notifyRedraw];
        return;
    }

    NSRange sel = folio_clamp_range(_selectedRange, _committedBuffer.length);
    if (sel.length > 0) {
        [self commitSurroundingReplacementAtRange:sel withText:@""];
        return;
    }

    if (_hasPrevBlock && sel.location <= 1) {
        folio_ios_on_surrounding_merge_prev();
        [self notifyRedraw];
        return;
    }

    if (sel.location == 0) {
        return;
    }

    NSRange charRange = [_committedBuffer rangeOfComposedCharacterSequenceAtIndex:(sel.location - 1)];
    NSUInteger minOrigin = _hasPrevBlock ? 1 : 0;
    if (charRange.location < minOrigin) {
        NSUInteger end = NSMaxRange(charRange);
        charRange = NSMakeRange(minOrigin, end > minOrigin ? (end - minOrigin) : 0);
    }
    if (charRange.length > 0) {
        [self commitSurroundingReplacementAtRange:charRange withText:@""];
    }
}

#pragma mark - UITextInputTraits

- (BOOL)isSecureTextEntry {
    return self.imePurpose == 1;
}

- (UITextAutocorrectionType)autocorrectionType {
    return (self.imePurpose == 1 || self.imePurpose == 2)
        ? UITextAutocorrectionTypeNo
        : UITextAutocorrectionTypeYes;
}

- (UITextAutocapitalizationType)autocapitalizationType {
    return (self.imePurpose == 1 || self.imePurpose == 2)
        ? UITextAutocapitalizationTypeNone
        : UITextAutocapitalizationTypeSentences;
}

- (UITextSpellCheckingType)spellCheckingType {
    return (self.imePurpose == 1 || self.imePurpose == 2)
        ? UITextSpellCheckingTypeNo
        : UITextSpellCheckingTypeYes;
}

- (UITextSmartQuotesType)smartQuotesType {
    return UITextSmartQuotesTypeNo;
}

- (UIKeyboardAppearance)keyboardAppearance {
    return self.darkTheme ? UIKeyboardAppearanceDark : UIKeyboardAppearanceLight;
}

- (UITextSmartDashesType)smartDashesType {
    return UITextSmartDashesTypeNo;
}

- (UIKeyboardType)keyboardType {
    return UIKeyboardTypeDefault;
}

- (UIReturnKeyType)returnKeyType {
    return UIReturnKeyDefault;
}

#pragma mark - UITextInput

- (id<UITextInputTokenizer>)tokenizer {
    return _tokenizer;
}

- (UITextPosition *)beginningOfDocument {
    return [FolioTextPosition positionWithIndex:0];
}

- (UITextPosition *)endOfDocument {
    return [FolioTextPosition positionWithIndex:[self visibleLength]];
}

- (nullable UITextRange *)selectedTextRange {
    return [FolioTextRange rangeWithNSRange:[self visibleSelectedRange]];
}

- (void)setSelectedTextRange:(nullable UITextRange *)selectedTextRange {
    if (![selectedTextRange isKindOfClass:[FolioTextRange class]]) {
        return;
    }
    NSRange r = folio_clamp_range(((FolioTextRange *)selectedTextRange).range, [self visibleLength]);
    if (_markedText != nil) {
        NSRange marked = [self visibleMarkedRange];
        if (r.location >= marked.location && NSMaxRange(r) <= NSMaxRange(marked)) {
            _markedSelectionInMarked = NSMakeRange(r.location - marked.location, r.length);
            return;
        }
        [self unmarkText];
        r = folio_clamp_range(r, _committedBuffer.length);
    }
    _selectedRange = r;
}

- (nullable UITextRange *)markedTextRange {
    NSRange m = [self visibleMarkedRange];
    if (m.location == NSNotFound) {
        return nil;
    }
    return [FolioTextRange rangeWithNSRange:m];
}

- (nullable NSString *)textInRange:(UITextRange *)range {
    if (![range isKindOfClass:[FolioTextRange class]]) {
        return nil;
    }
    NSString *vis = [self visibleText];
    NSRange r = folio_clamp_range(((FolioTextRange *)range).range, vis.length);
    return [vis substringWithRange:r];
}

- (void)replaceRange:(UITextRange *)range withText:(NSString *)text {
    if (![range isKindOfClass:[FolioTextRange class]]) {
        return;
    }
    NSString *safeText = text ?: @"";
    if (!_surroundingActive) {
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
        folio_ios_on_ime_preedit("", 0, 0);
        folio_ios_on_ime_commit(safeText.UTF8String);
        [self notifyRedraw];
        return;
    }

    NSRange visRange = folio_clamp_range(((FolioTextRange *)range).range, [self visibleLength]);
    if (_markedText == nil) {
        [self commitSurroundingReplacementAtRange:visRange withText:safeText];
        return;
    }

    // Map a visible range that may overlap `_markedText` back onto `_committedBuffer`.
    NSRange base = folio_clamp_range(_rustSelection, _committedBuffer.length);
    NSUInteger mStart = base.location;
    NSUInteger mEnd = mStart + _markedText.length;
    NSUInteger cEnd = NSMaxRange(base);
    NSUInteger vStart = visRange.location;
    NSUInteger vEnd = NSMaxRange(visRange);

    NSString *preservedPrefix = @"";
    NSString *preservedSuffix = @"";
    NSUInteger targetStart = 0;
    NSUInteger targetEnd = 0;

    if (vStart <= mStart) {
        targetStart = vStart;
    } else if (vStart >= mEnd) {
        targetStart = cEnd + (vStart - mEnd);
    } else {
        targetStart = mStart;
        preservedPrefix = [_markedText substringToIndex:(vStart - mStart)];
    }

    if (vEnd <= mStart) {
        targetEnd = vEnd;
    } else if (vEnd >= mEnd) {
        targetEnd = cEnd + (vEnd - mEnd);
    } else {
        targetEnd = cEnd;
        preservedSuffix = [_markedText substringFromIndex:(vEnd - mStart)];
    }

    NSString *combined = (preservedPrefix.length > 0 || preservedSuffix.length > 0)
        ? [NSString stringWithFormat:@"%@%@%@", preservedPrefix, safeText, preservedSuffix]
        : safeText;

    [self clearMarkedPreeditAndNotifyRust];
    NSUInteger lo = MIN(targetStart, targetEnd);
    NSUInteger hi = MAX(targetStart, targetEnd);
    [self commitSurroundingReplacementAtRange:NSMakeRange(lo, hi - lo) withText:combined];
}

- (void)setMarkedText:(nullable NSString *)markedText selectedRange:(NSRange)selectedRange {
    NSString *text = markedText ?: @"";
    if (text.length == 0) {
        _markedText = nil;
        _markedSelectionInMarked = NSMakeRange(0, 0);
        folio_ios_on_ime_preedit("", 0, 0);
        [self notifyRedraw];
        return;
    }

    _markedText = [text copy];
    _markedSelectionInMarked = folio_clamp_range(selectedRange, _markedText.length);
    intptr_t startUtf8 = (intptr_t)folio_utf8_byte_offset(_markedText, _markedSelectionInMarked.location);
    intptr_t endUtf8 = (intptr_t)folio_utf8_byte_offset(_markedText, NSMaxRange(_markedSelectionInMarked));
    folio_ios_on_ime_preedit(_markedText.UTF8String, startUtf8, endUtf8);
    [self notifyRedraw];
}

- (void)unmarkText {
    if (_markedText == nil) {
        return;
    }
    NSString *committed = _markedText;
    _markedText = nil;
    _markedSelectionInMarked = NSMakeRange(0, 0);
    folio_ios_on_ime_preedit("", 0, 0);

    if (!_surroundingActive) {
        folio_ios_on_ime_commit(committed.UTF8String);
        [self notifyRedraw];
        return;
    }

    [self commitSurroundingReplacementAtRange:_rustSelection withText:committed];
}

- (nullable UITextRange *)textRangeFromPosition:(UITextPosition *)fromPosition
                                     toPosition:(UITextPosition *)toPosition {
    if (![fromPosition isKindOfClass:[FolioTextPosition class]] ||
        ![toPosition isKindOfClass:[FolioTextPosition class]]) {
        return nil;
    }
    NSUInteger maxLen = [self visibleLength];
    NSUInteger a = MIN(((FolioTextPosition *)fromPosition).index, maxLen);
    NSUInteger b = MIN(((FolioTextPosition *)toPosition).index, maxLen);
    NSUInteger lo = MIN(a, b);
    NSUInteger hi = MAX(a, b);
    return [FolioTextRange rangeWithNSRange:NSMakeRange(lo, hi - lo)];
}

- (nullable UITextPosition *)positionFromPosition:(UITextPosition *)position offset:(NSInteger)offset {
    if (![position isKindOfClass:[FolioTextPosition class]]) {
        return nil;
    }
    NSInteger current = (NSInteger)((FolioTextPosition *)position).index;
    NSInteger target = current + offset;
    NSInteger maxLen = (NSInteger)[self visibleLength];
    if (target < 0 || target > maxLen) {
        return nil;
    }
    return [FolioTextPosition positionWithIndex:(NSUInteger)target];
}

- (nullable UITextPosition *)positionFromPosition:(UITextPosition *)position
                                      inDirection:(UITextLayoutDirection)direction
                                           offset:(NSInteger)offset {
    NSInteger signedOffset = offset;
    switch (direction) {
        case UITextLayoutDirectionLeft:
        case UITextLayoutDirectionUp:
            signedOffset = -offset;
            break;
        case UITextLayoutDirectionRight:
        case UITextLayoutDirectionDown:
            signedOffset = offset;
            break;
    }
    return [self positionFromPosition:position offset:signedOffset];
}

- (NSComparisonResult)comparePosition:(UITextPosition *)position toPosition:(UITextPosition *)other {
    NSUInteger a = [position isKindOfClass:[FolioTextPosition class]]
        ? ((FolioTextPosition *)position).index
        : 0;
    NSUInteger b = [other isKindOfClass:[FolioTextPosition class]]
        ? ((FolioTextPosition *)other).index
        : 0;
    if (a < b) {
        return NSOrderedAscending;
    }
    if (a > b) {
        return NSOrderedDescending;
    }
    return NSOrderedSame;
}

- (NSInteger)offsetFromPosition:(UITextPosition *)from toPosition:(UITextPosition *)toPosition {
    NSUInteger a = [from isKindOfClass:[FolioTextPosition class]]
        ? ((FolioTextPosition *)from).index
        : 0;
    NSUInteger b = [toPosition isKindOfClass:[FolioTextPosition class]]
        ? ((FolioTextPosition *)toPosition).index
        : 0;
    return (NSInteger)b - (NSInteger)a;
}

- (nullable UITextPosition *)positionWithinRange:(UITextRange *)range
                             farthestInDirection:(UITextLayoutDirection)direction {
    if (![range isKindOfClass:[FolioTextRange class]]) {
        return nil;
    }
    FolioTextRange *r = (FolioTextRange *)range;
    switch (direction) {
        case UITextLayoutDirectionLeft:
        case UITextLayoutDirectionUp:
            return r.start;
        case UITextLayoutDirectionRight:
        case UITextLayoutDirectionDown:
            return r.end;
    }
}

- (nullable UITextRange *)characterRangeByExtendingPosition:(UITextPosition *)position
                                                inDirection:(UITextLayoutDirection)direction {
    if (![position isKindOfClass:[FolioTextPosition class]]) {
        return nil;
    }
    NSUInteger maxLen = [self visibleLength];
    NSUInteger idx = MIN(((FolioTextPosition *)position).index, maxLen);
    switch (direction) {
        case UITextLayoutDirectionLeft:
        case UITextLayoutDirectionUp:
            return [FolioTextRange rangeWithNSRange:NSMakeRange(0, idx)];
        case UITextLayoutDirectionRight:
        case UITextLayoutDirectionDown:
            return [FolioTextRange rangeWithNSRange:NSMakeRange(idx, maxLen - idx)];
    }
}

- (NSWritingDirection)baseWritingDirectionForPosition:(UITextPosition *)position
                                          inDirection:(UITextStorageDirection)direction {
    (void)position;
    (void)direction;
    return NSWritingDirectionLeftToRight;
}

- (void)setBaseWritingDirection:(NSWritingDirection)writingDirection forRange:(UITextRange *)range {
    (void)writingDirection;
    (void)range;
}

- (CGRect)firstRectForRange:(UITextRange *)range {
    (void)range;
    return CGRectMake(0.0, 0.0, MAX(2.0, self.bounds.size.width), MAX(16.0, self.bounds.size.height));
}

- (CGRect)caretRectForPosition:(UITextPosition *)position {
    (void)position;
    return CGRectMake(0.0, 0.0, MAX(2.0, self.bounds.size.width), MAX(16.0, self.bounds.size.height));
}

- (NSArray<UITextSelectionRect *> *)selectionRectsForRange:(UITextRange *)range {
    (void)range;
    return @[];
}

- (nullable UITextPosition *)closestPositionToPoint:(CGPoint)point {
    (void)point;
    NSRange sel = [self visibleSelectedRange];
    return [FolioTextPosition positionWithIndex:NSMaxRange(sel)];
}

- (nullable UITextPosition *)closestPositionToPoint:(CGPoint)point withinRange:(UITextRange *)range {
    (void)point;
    return range.end;
}

- (nullable UITextRange *)characterRangeAtPoint:(CGPoint)point {
    (void)point;
    return nil;
}

@end

#pragma mark - Clipboard metadata tracking (zero iOS 16+ paste banners)

static NSInteger gLastWrittenChangeCount = -1;
static BOOL gHasWrittenClipboard = NO;

#pragma mark - FolioIosBridgeController

typedef NS_ENUM(NSInteger, FolioPickerMode) {
    FolioPickerModeNone = 0,
    FolioPickerModeOpen = 1,
    FolioPickerModeExport = 2,
};

@interface FolioIosBridgeController : NSObject <UIApplicationDelegate, UIDocumentPickerDelegate>
+ (instancetype)shared;
- (void)installObservers;
- (void)handleSceneConnected:(UIWindowScene *)windowScene delegate:(id<UIWindowSceneDelegate>)delegate;
- (void)handleSceneDidBecomeActive:(UIWindowScene *)windowScene;
- (void)notifyClipboardMeta;
- (BOOL)handleIncomingURL:(NSURL *)url;
- (void)deliverExternalFileURL:(NSURL *)url;
- (void)handleImeEnabled:(BOOL)enabled purpose:(int32_t)purpose rect:(CGRect)rect;
- (void)handleRequestShowKeyboard;
- (void)handleSurroundingActive:(BOOL)active
                           text:(NSString *)text
                    cursorUtf16:(NSUInteger)cursorUtf16
                    anchorUtf16:(NSUInteger)anchorUtf16
                   hasPrevBlock:(BOOL)hasPrevBlock;
- (void)handleSetUndoStateCanUndo:(BOOL)canUndo canRedo:(BOOL)canRedo;
- (void)handleOpenFilePickerWithRequestId:(uint64_t)requestId accept:(NSString *)accept;
- (void)handleSaveFileBytesWithName:(NSString *)suggestedName data:(NSData *)data;
- (void)handleSetThemeHex:(NSString *)hexBg isDark:(BOOL)isDark;
- (void)handleSetThemeFollowsSystem:(BOOL)followsSystem;
- (void)handleOpenUrl:(NSString *)urlString;
- (void)handleOpenOAuthAuthSheetWithURL:(NSString *)authUrlString
                         redirectPrefix:(NSString *)redirectPrefix;
- (void)reportSystemAppearanceForce:(BOOL)force;
- (void)triggerRedraw;
- (void)handleRequestVsyncFrame;
- (void)handleLifecycleSuspended;
@end

@implementation FolioIosBridgeController {
    __weak UIWindowScene *_activeWindowScene;
    __weak id<UIWindowSceneDelegate> _activeSceneDelegate;
    __weak UIWindow *_knownWinitWindow;
    __weak UIWindow *_attachedWindow;
    __weak UIView *_winitView;
    FolioLayoutObserverView * _Nullable _layoutObserver;
    FolioTextInputView * _Nullable _textInputView;
    CADisplayLink * _Nullable _vsyncDisplayLink;

    BOOL _desiredImeEnabled;
    BOOL _pendingShowIme;
    int32_t _desiredImePurpose;
    CGRect _desiredCaretRect;
    BOOL _firstResponderSyncScheduled;
    BOOL _cachedCanUndo;
    BOOL _cachedCanRedo;

    BOOL _hasCachedTheme;
    UIColor * _Nullable _cachedThemeBg;
    BOOL _cachedThemeIsDark;
    BOOL _cachedThemeFollowsSystem;
    BOOL _hasSentSystemAppearance;
    BOOL _lastSentSystemDark;

    CGFloat _keyboardBottomInset;
    BOOL _hasPushedInsets;
    UIEdgeInsets _lastSafeInsets;
    CGFloat _lastImeBottom;

    FolioPickerMode _pickerMode;
    uint64_t _pendingOpenRequestId;
    NSURL * _Nullable _pendingExportTempURL;
}

+ (instancetype)shared {
    static FolioIosBridgeController *instance = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        instance = [[self alloc] init];
    });
    return instance;
}

- (instancetype)init {
    self = [super init];
    if (self) {
        _desiredCaretRect = CGRectMake(0.0, 0.0, 2.0, 20.0);
        _lastSafeInsets = UIEdgeInsetsZero;
        _cachedThemeFollowsSystem = YES;
        _hasSentSystemAppearance = NO;
        _lastSentSystemDark = NO;
    }
    return self;
}

- (void)installObservers {
    NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
    [nc addObserver:self
           selector:@selector(onAppDidFinishLaunching:)
               name:UIApplicationDidFinishLaunchingNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onAppDidBecomeActive:)
               name:UIApplicationDidBecomeActiveNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onAppDidEnterBackground:)
               name:UIApplicationDidEnterBackgroundNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onWindowDidBecomeKey:)
               name:UIWindowDidBecomeKeyNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onWindowDidBecomeVisible:)
               name:UIWindowDidBecomeVisibleNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onKeyboardWillChangeFrame:)
               name:UIKeyboardWillChangeFrameNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onKeyboardWillHide:)
               name:UIKeyboardWillHideNotification
             object:nil];
    [nc addObserver:self
           selector:@selector(onOrientationDidChange:)
               name:UIDeviceOrientationDidChangeNotification
             object:nil];

    if ([UIApplication sharedApplication] != nil) {
        [self reportSystemAppearanceForce:NO];
    } else {
        __weak typeof(self) weakSelf = self;
        dispatch_async(dispatch_get_main_queue(), ^{
            [weakSelf reportSystemAppearanceForce:NO];
        });
    }
}

#pragma mark - Host window attachment and redraw hook

- (FolioTextInputView *)ensureTextInputView {
    if (_textInputView == nil) {
        _textInputView = [[FolioTextInputView alloc] initWithFrame:_desiredCaretRect];
        _textInputView.darkTheme = _cachedThemeIsDark;
        [_textInputView setCanUndo:_cachedCanUndo canRedo:_cachedCanRedo];
        __weak typeof(self) weakSelf = self;
        _textInputView.onRequestRedraw = ^{
            [weakSelf triggerRedraw];
        };
    }
    return _textInputView;
}

- (UIWindowScene * _Nullable)resolveActiveWindowScene {
    if (_activeWindowScene != nil) {
        return _activeWindowScene;
    }
    UIApplication *app = [UIApplication sharedApplication];
    for (UIScene *scene in app.connectedScenes) {
        if ([scene isKindOfClass:[UIWindowScene class]]) {
            _activeWindowScene = (UIWindowScene *)scene;
            return _activeWindowScene;
        }
    }
    return nil;
}

- (void)adoptWinitWindowIntoActiveScene {
    UIWindowScene *scene = [self resolveActiveWindowScene];
    UIWindow *win = _knownWinitWindow ?: folio_find_host_window();
    if (!scene || !win) {
        return;
    }
    if (folio_is_winit_window(win)) {
        _knownWinitWindow = win;
    }
    if (win.windowScene != scene) {
        win.windowScene = scene;
        CGRect bounds = scene.coordinateSpace.bounds;
        if (!CGRectIsEmpty(bounds)) {
            win.frame = bounds;
        }
        [win makeKeyAndVisible];
    }
    if (_activeSceneDelegate != nil && [_activeSceneDelegate respondsToSelector:@selector(setWindow:)]) {
        if (_activeSceneDelegate.window != win) {
            _activeSceneDelegate.window = win;
        }
    }
}

- (void)handleSceneConnected:(UIWindowScene *)windowScene delegate:(id<UIWindowSceneDelegate>)delegate {
    _activeWindowScene = windowScene;
    _activeSceneDelegate = delegate;
    [self adoptWinitWindowIntoActiveScene];
    [self attachToHostWindowIfNeeded];
    [self reportSystemAppearanceForce:NO];
    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
        [weakSelf adoptWinitWindowIntoActiveScene];
        [weakSelf attachToHostWindowIfNeeded];
        [weakSelf pushSafeInsetsForce:YES];
        [weakSelf reportSystemAppearanceForce:NO];
        [weakSelf triggerRedraw];
    });
}

- (void)handleSceneDidBecomeActive:(UIWindowScene *)windowScene {
    _activeWindowScene = windowScene;
    [self adoptWinitWindowIntoActiveScene];
    [self attachToHostWindowIfNeeded];
    [self pushSafeInsetsForce:NO];
    [self reportSystemAppearanceForce:NO];
    [self notifyClipboardMeta];
    [self triggerRedraw];
}

- (void)notifyClipboardMeta {
    UIPasteboard *pb = [UIPasteboard generalPasteboard];
    BOOL hasStrings = pb.hasStrings;
    NSInteger cc = pb.changeCount;
    BOOL externalChanged = !gHasWrittenClipboard || (cc != gLastWrittenChangeCount);
    if (!hasStrings || externalChanged) {
        gHasWrittenClipboard = NO;
        gLastWrittenChangeCount = -1;
    }
    folio_ios_on_clipboard_meta_changed(hasStrings ? true : false, externalChanged ? true : false);
}

- (BOOL)attachToHostWindowIfNeeded {
    [self adoptWinitWindowIntoActiveScene];
    UIWindow *window = _knownWinitWindow ?: folio_find_host_window();
    UIView *rootView = window.rootViewController.view;
    if (!window || !rootView) {
        return NO;
    }

    if (_attachedWindow == window && _winitView == rootView && _textInputView.superview == rootView) {
        return YES;
    }

    _attachedWindow = window;
    _winitView = rootView;

    // `winit 0.30.13`'s `WinitUIView` relies on `-setNeedsDisplay` (`-drawRect:`) to emit
    // `WindowEvent::RedrawRequested` while `wgpu` attaches a `CAMetalLayer` sublayer.
    rootView.opaque = YES;
    rootView.contentMode = UIViewContentModeRedraw;

    [_layoutObserver removeFromSuperview];
    FolioLayoutObserverView *observer = [[FolioLayoutObserverView alloc] initWithFrame:rootView.bounds];
    __weak typeof(self) weakSelf = self;
    observer.onMetricsChanged = ^{
        [weakSelf pushSafeInsetsForce:NO];
    };
    observer.onAppearanceChanged = ^{
        [weakSelf reportSystemAppearanceForce:NO];
    };
    [rootView addSubview:observer];
    _layoutObserver = observer;

    FolioTextInputView *inputView = [self ensureTextInputView];
    if (inputView.superview != nil) {
        [inputView removeFromSuperview];
    }
    inputView.hostWinitView = rootView;
    inputView.frame = _desiredCaretRect;
    inputView.imePurpose = _desiredImePurpose;
    [inputView setCanUndo:_cachedCanUndo canRedo:_cachedCanRedo];
    [rootView addSubview:inputView];
    [inputView hydrateFromRustSnapshotIfUnset];

    if (_hasCachedTheme) {
        [self applyThemeToAttachedWindow];
    }

    [self pushSafeInsetsForce:YES];
    [self reportSystemAppearanceForce:NO];
    [self notifyClipboardMeta];
    [self triggerRedraw];

    if (_desiredImeEnabled && _pendingShowIme) {
        [self scheduleFirstResponderSync];
    }

    dispatch_async(dispatch_get_main_queue(), ^{
        [weakSelf pushSafeInsetsForce:NO];
        [weakSelf triggerRedraw];
    });
    return YES;
}

- (void)triggerRedraw {
    if (_winitView == nil) {
        [self attachToHostWindowIfNeeded];
    }
    if (_winitView != nil) {
        [_winitView setNeedsDisplay];
    }
}

#pragma mark - Lifecycle, keyboard, and safe-area notifications

- (void)onAppDidFinishLaunching:(NSNotification *)note {
    UIApplication *app = [UIApplication sharedApplication];
    if (app.delegate == nil) {
        app.delegate = self;
    }

    NSURL *launchURL = note.userInfo[UIApplicationLaunchOptionsURLKey];
    if ([launchURL isKindOfClass:[NSURL class]]) {
        [self handleIncomingURL:launchURL];
    }

    [self reportSystemAppearanceForce:NO];

    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
        [weakSelf attachToHostWindowIfNeeded];
    });
}

- (void)onAppDidBecomeActive:(NSNotification *)note {
    (void)note;
    [self attachToHostWindowIfNeeded];
    [self pushSafeInsetsForce:NO];
    [self reportSystemAppearanceForce:NO];
    [self notifyClipboardMeta];
    [self triggerRedraw];
}

- (void)onAppDidEnterBackground:(NSNotification *)note {
    (void)note;
    [self handleLifecycleSuspended];
}

- (void)handleRequestVsyncFrame {
    if (_vsyncDisplayLink == nil) {
        CADisplayLink *link = [CADisplayLink displayLinkWithTarget:self
                                                          selector:@selector(onVsyncDisplayLinkTick:)];
        if (@available(iOS 15.0, *)) {
            link.preferredFrameRateRange = CAFrameRateRangeMake(80.0f, 120.0f, 120.0f);
        }
        link.paused = YES;
        [link addToRunLoop:[NSRunLoop mainRunLoop] forMode:NSRunLoopCommonModes];
        _vsyncDisplayLink = link;
    }
    _vsyncDisplayLink.paused = NO;
}

- (void)onVsyncDisplayLinkTick:(CADisplayLink *)link {
    // Pause first so idle CPU stays 0.0% and any synchronous re-arm inside Rust is kept.
    link.paused = YES;
    int64_t frameTimeNanos = (int64_t)(link.timestamp * 1000000000.0);
    if (frameTimeNanos <= 0) {
        frameTimeNanos = (int64_t)(CACurrentMediaTime() * 1000000000.0);
    }
    folio_ios_on_vsync_frame(frameTimeNanos);
}

- (void)handleLifecycleSuspended {
    if (_vsyncDisplayLink != nil) {
        _vsyncDisplayLink.paused = YES;
    }
    folio_ios_on_lifecycle_suspended();
}

- (void)onWindowDidBecomeKey:(NSNotification *)note {
    if ([note.object isKindOfClass:[UIWindow class]] && folio_is_winit_window((UIWindow *)note.object)) {
        _knownWinitWindow = (UIWindow *)note.object;
    }
    [self attachToHostWindowIfNeeded];
}

- (void)onWindowDidBecomeVisible:(NSNotification *)note {
    if ([note.object isKindOfClass:[UIWindow class]] && folio_is_winit_window((UIWindow *)note.object)) {
        _knownWinitWindow = (UIWindow *)note.object;
    }
    [self attachToHostWindowIfNeeded];
}

- (void)onOrientationDidChange:(NSNotification *)note {
    (void)note;
    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
        [weakSelf attachToHostWindowIfNeeded];
        [weakSelf pushSafeInsetsForce:NO];
        [weakSelf triggerRedraw];
    });
}

- (void)onKeyboardWillChangeFrame:(NSNotification *)note {
    if (![self attachToHostWindowIfNeeded] || _winitView == nil) {
        return;
    }
    NSValue *endVal = note.userInfo[UIKeyboardFrameEndUserInfoKey];
    if (![endVal isKindOfClass:[NSValue class]]) {
        return;
    }
    CGRect endScreenRect = endVal.CGRectValue;
    CGRect endInView = [_winitView convertRect:endScreenRect fromView:nil];
    CGRect intersection = CGRectIntersection(_winitView.bounds, endInView);
    CGFloat overlap = 0.0;
    if (!CGRectIsNull(intersection) && !CGRectIsEmpty(intersection)) {
        if (CGRectGetMaxY(endInView) >= CGRectGetMaxY(_winitView.bounds) - 2.0) {
            overlap = MAX(0.0, CGRectGetMaxY(_winitView.bounds) - CGRectGetMinY(endInView));
        }
    }
    _keyboardBottomInset = overlap;
    [self pushSafeInsetsForce:NO];
    [self triggerRedraw];
}

- (void)onKeyboardWillHide:(NSNotification *)note {
    (void)note;
    _keyboardBottomInset = 0.0;
    [self pushSafeInsetsForce:NO];
    [self triggerRedraw];
}

- (void)pushSafeInsetsForce:(BOOL)force {
    if (_winitView == nil) {
        return;
    }
    UIEdgeInsets safe = _winitView.safeAreaInsets;
    CGFloat imeBottom = MAX(0.0, _keyboardBottomInset);
    BOOL changed = !_hasPushedInsets ||
        fabs(safe.top - _lastSafeInsets.top) > 0.25 ||
        fabs(safe.right - _lastSafeInsets.right) > 0.25 ||
        fabs(safe.bottom - _lastSafeInsets.bottom) > 0.25 ||
        fabs(safe.left - _lastSafeInsets.left) > 0.25 ||
        fabs(imeBottom - _lastImeBottom) > 0.25;
    if (!force && !changed) {
        return;
    }
    _hasPushedInsets = YES;
    _lastSafeInsets = safe;
    _lastImeBottom = imeBottom;
    folio_ios_on_safe_insets(
        (double)MAX(0.0, safe.top),
        (double)MAX(0.0, safe.right),
        (double)MAX(0.0, safe.bottom),
        (double)MAX(0.0, safe.left),
        (double)imeBottom
    );
    [self triggerRedraw];
}

#pragma mark - IME & surrounding text

- (void)scheduleFirstResponderSync {
    if (_firstResponderSyncScheduled) {
        return;
    }
    _firstResponderSyncScheduled = YES;
    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_main_queue(), ^{
        FolioIosBridgeController *strongSelf = weakSelf;
        if (!strongSelf) {
            return;
        }
        strongSelf->_firstResponderSyncScheduled = NO;
        if (![strongSelf attachToHostWindowIfNeeded] || strongSelf->_textInputView == nil) {
            return;
        }
        if (strongSelf->_desiredImeEnabled) {
            if (strongSelf->_pendingShowIme) {
                strongSelf->_pendingShowIme = NO;
                if (![strongSelf->_textInputView isFirstResponder]) {
                    [strongSelf->_textInputView becomeFirstResponder];
                }
            }
        } else {
            strongSelf->_pendingShowIme = NO;
            if ([strongSelf->_textInputView isFirstResponder]) {
                [strongSelf->_textInputView resignFirstResponder];
            }
            // WinitView unconditionally returns YES from -canBecomeFirstResponder and implements
            // UIKeyInput, so UIKit promotes it when its subview resigns. Resign WinitView and
            // call -endEditing:YES on the window so opening Settings cleanly dismisses the keyboard.
            if (strongSelf->_winitView != nil && [strongSelf->_winitView isFirstResponder]) {
                [strongSelf->_winitView resignFirstResponder];
            }
            if (strongSelf->_attachedWindow != nil) {
                [strongSelf->_attachedWindow endEditing:YES];
            }
        }
    });
}

- (void)handleRequestShowKeyboard {
    _pendingShowIme = YES;
    [self scheduleFirstResponderSync];
}

- (void)handleImeEnabled:(BOOL)enabled purpose:(int32_t)purpose rect:(CGRect)rect {
    _desiredImeEnabled = enabled;
    if (!enabled) {
        _pendingShowIme = NO;
    }
    BOOL purposeChanged = (_desiredImePurpose != purpose);
    _desiredImePurpose = purpose;
    _desiredCaretRect = CGRectMake(
        MAX(0.0, rect.origin.x),
        MAX(0.0, rect.origin.y),
        MAX(2.0, rect.size.width),
        MAX(16.0, rect.size.height)
    );

    if ([self attachToHostWindowIfNeeded] && _textInputView != nil) {
        _textInputView.frame = _desiredCaretRect;
        _textInputView.imePurpose = _desiredImePurpose;
        if (purposeChanged && [_textInputView isFirstResponder]) {
            [_textInputView reloadInputViews];
        }
    }
    [self scheduleFirstResponderSync];
}

- (void)handleSurroundingActive:(BOOL)active
                           text:(NSString *)text
                    cursorUtf16:(NSUInteger)cursorUtf16
                    anchorUtf16:(NSUInteger)anchorUtf16
                   hasPrevBlock:(BOOL)hasPrevBlock {
    [self attachToHostWindowIfNeeded];
    FolioTextInputView *inputView = [self ensureTextInputView];
    [inputView applySurroundingActive:active
                                 text:text
                          cursorUtf16:cursorUtf16
                          anchorUtf16:anchorUtf16
                         hasPrevBlock:hasPrevBlock];
}

- (void)handleSetUndoStateCanUndo:(BOOL)canUndo canRedo:(BOOL)canRedo {
    _cachedCanUndo = canUndo;
    _cachedCanRedo = canRedo;
    if (_textInputView != nil) {
        [_textInputView setCanUndo:canUndo canRedo:canRedo];
    }
}

#pragma mark - Theme & external URLs

- (void)reportSystemAppearanceForce:(BOOL)force {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    UIScreen *screen = _attachedWindow.windowScene.screen
        ?: _activeWindowScene.screen
        ?: [UIScreen mainScreen];
#pragma clang diagnostic pop
    UIUserInterfaceStyle style = screen.traitCollection.userInterfaceStyle;
    if (style == UIUserInterfaceStyleUnspecified && _cachedThemeFollowsSystem) {
        UIWindowScene *scene = _attachedWindow.windowScene ?: _activeWindowScene;
        if (scene != nil) {
            style = scene.traitCollection.userInterfaceStyle;
        }
    }
    BOOL isDark = (style == UIUserInterfaceStyleDark);
    if (!force && _hasSentSystemAppearance && _lastSentSystemDark == isDark) {
        return;
    }
    _hasSentSystemAppearance = YES;
    _lastSentSystemDark = isDark;
    folio_ios_on_system_appearance_changed(isDark ? true : false);
    [self triggerRedraw];
}

- (void)applyThemeToAttachedWindow {
    if (_attachedWindow == nil) {
        return;
    }
    _attachedWindow.overrideUserInterfaceStyle = _cachedThemeFollowsSystem
        ? UIUserInterfaceStyleUnspecified
        : (_cachedThemeIsDark ? UIUserInterfaceStyleDark : UIUserInterfaceStyleLight);
    if (_textInputView != nil) {
        BOOL changed = (_textInputView.darkTheme != _cachedThemeIsDark);
        _textInputView.darkTheme = _cachedThemeIsDark;
        if (changed && [_textInputView isFirstResponder]) {
            [_textInputView reloadInputViews];
        }
    }
    if (_cachedThemeBg != nil) {
        _attachedWindow.backgroundColor = _cachedThemeBg;
        if (_winitView != nil) {
            _winitView.backgroundColor = _cachedThemeBg;
        }
    }
    [_attachedWindow.rootViewController setNeedsStatusBarAppearanceUpdate];
}

- (void)handleSetThemeHex:(NSString *)hexBg isDark:(BOOL)isDark {
    _hasCachedTheme = YES;
    _cachedThemeBg = folio_color_from_hex(hexBg);
    _cachedThemeIsDark = isDark;
    [self attachToHostWindowIfNeeded];
    [self applyThemeToAttachedWindow];
}

- (void)handleSetThemeFollowsSystem:(BOOL)followsSystem {
    _cachedThemeFollowsSystem = followsSystem;
    [self attachToHostWindowIfNeeded];
    if (_hasCachedTheme || followsSystem) {
        [self applyThemeToAttachedWindow];
    }
    if (followsSystem) {
        [self reportSystemAppearanceForce:NO];
    }
}

- (void)handleOpenUrl:(NSString *)urlString {
    NSURL *url = [NSURL URLWithString:urlString];
    if (!url) {
        return;
    }
    [[UIApplication sharedApplication] openURL:url options:@{} completionHandler:nil];
}

- (void)handleOpenOAuthAuthSheetWithURL:(NSString *)authUrlString
                         redirectPrefix:(NSString *)redirectPrefix {
    if (authUrlString.length == 0 || redirectPrefix.length == 0) {
        return;
    }
    NSURL *authURL = [NSURL URLWithString:authUrlString];
    if (!authURL || [authURL.scheme caseInsensitiveCompare:@"https"] != NSOrderedSame) {
        return;
    }
    if (![self attachToHostWindowIfNeeded]) {
        folio_ios_on_oauth_auth_sheet_cancelled();
        [self triggerRedraw];
        return;
    }
    UIViewController *presenter = folio_top_presenter(_attachedWindow);
    if (!presenter) {
        folio_ios_on_oauth_auth_sheet_cancelled();
        [self triggerRedraw];
        return;
    }

    FolioOAuthSheetViewController *sheet =
        [[FolioOAuthSheetViewController alloc] initWithAuthURL:authURL
                                                redirectPrefix:redirectPrefix];
    __weak typeof(self) weakSelf = self;
    sheet.onCallbackUrl = ^(NSString *callbackUrl) {
        const char *utf8 = callbackUrl.UTF8String;
        if (utf8 != NULL && callbackUrl.length > 0) {
            folio_ios_on_oauth_callback_url(utf8);
            [weakSelf triggerRedraw];
        }
    };
    sheet.onCancelled = ^{
        folio_ios_on_oauth_auth_sheet_cancelled();
        [weakSelf triggerRedraw];
    };
    UINavigationController *nav = [[UINavigationController alloc] initWithRootViewController:sheet];
    nav.modalPresentationStyle = UIModalPresentationPageSheet;
    nav.presentationController.delegate = sheet;
    [presenter presentViewController:nav animated:YES completion:nil];
}

#pragma mark - Document picker & external Open In

- (void)handleOpenFilePickerWithRequestId:(uint64_t)requestId accept:(NSString *)accept {
    if (![self attachToHostWindowIfNeeded]) {
        return;
    }
    UIViewController *presenter = folio_top_presenter(_attachedWindow);
    if (!presenter) {
        return;
    }

    NSMutableArray<UTType *> *types = [NSMutableArray arrayWithObjects:UTTypeText, UTTypePlainText, UTTypeData, nil];
    if (accept.length > 0) {
        for (NSString *rawPart in [accept componentsSeparatedByString:@","]) {
            NSString *ext = [rawPart stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
            if ([ext hasPrefix:@"."]) {
                ext = [ext substringFromIndex:1];
            }
            if (ext.length == 0) {
                continue;
            }
            UTType *ut = [UTType typeWithFilenameExtension:ext];
            if (ut != nil && ![types containsObject:ut]) {
                [types addObject:ut];
            }
        }
    }

    [self cleanupPendingExportTempFile];
    _pickerMode = FolioPickerModeOpen;
    _pendingOpenRequestId = requestId;

    UIDocumentPickerViewController *picker =
        [[UIDocumentPickerViewController alloc] initForOpeningContentTypes:types asCopy:YES];
    picker.delegate = self;
    picker.allowsMultipleSelection = NO;
    [presenter presentViewController:picker animated:YES completion:nil];
}

- (void)handleSaveFileBytesWithName:(NSString *)suggestedName data:(NSData *)data {
    if (![self attachToHostWindowIfNeeded]) {
        return;
    }
    UIViewController *presenter = folio_top_presenter(_attachedWindow);
    if (!presenter) {
        return;
    }

    NSString *cleanName = suggestedName.lastPathComponent;
    if (cleanName.length == 0 || [cleanName isEqualToString:@"."] || [cleanName isEqualToString:@".."]) {
        cleanName = @"Untitled.md";
    }
    NSString *tempPath = [NSTemporaryDirectory() stringByAppendingPathComponent:cleanName];
    NSURL *tempURL = [NSURL fileURLWithPath:tempPath];
    if (![data writeToURL:tempURL atomically:YES]) {
        return;
    }

    [self cleanupPendingExportTempFile];
    _pendingExportTempURL = tempURL;
    _pickerMode = FolioPickerModeExport;

    UIDocumentPickerViewController *picker =
        [[UIDocumentPickerViewController alloc] initForExportingURLs:@[tempURL] asCopy:YES];
    picker.delegate = self;
    [presenter presentViewController:picker animated:YES completion:nil];
}

- (void)cleanupPendingExportTempFile {
    if (_pendingExportTempURL != nil) {
        [[NSFileManager defaultManager] removeItemAtURL:_pendingExportTempURL error:nil];
        _pendingExportTempURL = nil;
    }
}

- (void)documentPicker:(UIDocumentPickerViewController *)controller didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    (void)controller;
    FolioPickerMode mode = _pickerMode;
    uint64_t requestId = _pendingOpenRequestId;
    _pickerMode = FolioPickerModeNone;

    if (mode == FolioPickerModeOpen) {
        NSURL *first = urls.firstObject;
        if (!first) {
            return;
        }
        BOOL accessed = [first startAccessingSecurityScopedResource];
        NSData *data = [NSData dataWithContentsOfURL:first];
        if (accessed) {
            [first stopAccessingSecurityScopedResource];
        }
        if (data != nil) {
            NSString *name = first.lastPathComponent.length > 0 ? first.lastPathComponent : @"Untitled.md";
            folio_ios_on_picked_file(requestId, name.UTF8String, (const uint8_t *)data.bytes, (uintptr_t)data.length);
            [self triggerRedraw];
        }
    } else if (mode == FolioPickerModeExport) {
        [self cleanupPendingExportTempFile];
    }
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)controller {
    (void)controller;
    if (_pickerMode == FolioPickerModeExport) {
        [self cleanupPendingExportTempFile];
    }
    _pickerMode = FolioPickerModeNone;
}

- (BOOL)handleIncomingURL:(NSURL *)url {
    if (!url) {
        return NO;
    }
    if (folio_is_oauth_callback_scheme(url.scheme)) {
        const char *utf8 = url.absoluteString.UTF8String;
        if (utf8 != NULL && utf8[0] != '\0') {
            folio_ios_on_oauth_callback_url(utf8);
            [self triggerRedraw];
        }
        return YES;
    }
    [self deliverExternalFileURL:url];
    return YES;
}

- (void)deliverExternalFileURL:(NSURL *)url {
    BOOL accessed = [url startAccessingSecurityScopedResource];
    NSData *data = [NSData dataWithContentsOfURL:url];
    if (accessed) {
        [url stopAccessingSecurityScopedResource];
    }
    if (data == nil) {
        return;
    }
    NSString *name = url.lastPathComponent.length > 0 ? url.lastPathComponent : @"Untitled.md";
    folio_ios_on_external_bytes(name.UTF8String, (const uint8_t *)data.bytes, (uintptr_t)data.length);
    [self triggerRedraw];
}

- (BOOL)application:(UIApplication *)app
            openURL:(NSURL *)url
            options:(NSDictionary<UIApplicationOpenURLOptionsKey, id> *)options {
    (void)app;
    (void)options;
    return [self handleIncomingURL:url];
}

@end

#pragma mark - FolioSceneDelegate (iOS 26/27+ mandatory UIScene lifecycle)

@interface FolioSceneDelegate : UIResponder <UIWindowSceneDelegate>
@property (strong, nonatomic, nullable) UIWindow *window;
@end

@implementation FolioSceneDelegate

- (void)scene:(UIScene *)scene
    willConnectToSession:(UISceneSession *)session
                 options:(UISceneConnectionOptions *)connectionOptions {
    (void)session;
    if ([scene isKindOfClass:[UIWindowScene class]]) {
        [[FolioIosBridgeController shared] handleSceneConnected:(UIWindowScene *)scene delegate:self];
    }
    for (UIOpenURLContext *ctx in connectionOptions.URLContexts) {
        if (ctx.URL != nil) {
            [[FolioIosBridgeController shared] handleIncomingURL:ctx.URL];
        }
    }
}

- (void)sceneDidBecomeActive:(UIScene *)scene {
    if ([scene isKindOfClass:[UIWindowScene class]]) {
        [[FolioIosBridgeController shared] handleSceneDidBecomeActive:(UIWindowScene *)scene];
    }
}

- (void)sceneWillEnterForeground:(UIScene *)scene {
    if ([scene isKindOfClass:[UIWindowScene class]]) {
        [[FolioIosBridgeController shared] handleSceneDidBecomeActive:(UIWindowScene *)scene];
    }
}

- (void)sceneWillResignActive:(UIScene *)scene {
    (void)scene;
    [[FolioIosBridgeController shared] handleLifecycleSuspended];
}

- (void)sceneDidEnterBackground:(UIScene *)scene {
    (void)scene;
    [[FolioIosBridgeController shared] handleLifecycleSuspended];
}

- (void)scene:(UIScene *)scene openURLContexts:(NSSet<UIOpenURLContext *> *)URLContexts {
    (void)scene;
    for (UIOpenURLContext *ctx in URLContexts) {
        if (ctx.URL != nil) {
            [[FolioIosBridgeController shared] handleIncomingURL:ctx.URL];
        }
    }
}

@end

#pragma mark - C FFI vtable trampolines

static void folio_run_on_main(dispatch_block_t block) {
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_async(dispatch_get_main_queue(), block);
    }
}

static void host_set_ime_state(
    bool enabled,
    int32_t purpose,
    float x,
    float y,
    float width,
    float height
) {
    CGRect rect = CGRectMake((CGFloat)x, (CGFloat)y, (CGFloat)width, (CGFloat)height);
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleImeEnabled:(enabled ? YES : NO)
                                                    purpose:purpose
                                                       rect:rect];
    });
}

static void host_set_surrounding_text(
    bool active,
    const char *text_utf8,
    uintptr_t cursor_utf16,
    uintptr_t anchor_utf16,
    bool has_prev_block
) {
    NSString *text = text_utf8 ? [NSString stringWithUTF8String:text_utf8] : @"";
    if (!text) {
        text = @"";
    }
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleSurroundingActive:(active ? YES : NO)
                                                              text:text
                                                       cursorUtf16:(NSUInteger)cursor_utf16
                                                       anchorUtf16:(NSUInteger)anchor_utf16
                                                      hasPrevBlock:(has_prev_block ? YES : NO)];
    });
}

static void host_clipboard_write(const char *utf8_text) {
    NSString *text = utf8_text ? [NSString stringWithUTF8String:utf8_text] : @"";
    if (!text) {
        text = @"";
    }
    folio_run_on_main(^{
        UIPasteboard *pb = [UIPasteboard generalPasteboard];
        pb.string = text;
        gLastWrittenChangeCount = pb.changeCount;
        gHasWrittenClipboard = (text.length > 0);
    });
}

static char *host_clipboard_read(void) {
    __block NSString *pasteString = nil;
    if ([NSThread isMainThread]) {
        pasteString = [UIPasteboard generalPasteboard].string;
    } else {
        dispatch_sync(dispatch_get_main_queue(), ^{
            pasteString = [UIPasteboard generalPasteboard].string;
        });
    }
    if (!pasteString) {
        return NULL;
    }
    const char *utf8 = pasteString.UTF8String;
    if (!utf8) {
        return NULL;
    }
    return strdup(utf8);
}

static void host_free_host_string(char *ptr) {
    free(ptr);
}

static void host_open_file_picker(uint64_t request_id, const char *accept_utf8) {
    NSString *accept = accept_utf8 ? [NSString stringWithUTF8String:accept_utf8] : @"";
    if (!accept) {
        accept = @"";
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        [[FolioIosBridgeController shared] handleOpenFilePickerWithRequestId:request_id
                                                                      accept:accept];
    });
}

static void host_save_file_bytes(
    const char *suggested_name_utf8,
    const char *mime_type_utf8,
    const uint8_t *bytes,
    uintptr_t len
) {
    (void)mime_type_utf8;
    NSString *name = suggested_name_utf8 ? [NSString stringWithUTF8String:suggested_name_utf8] : @"Untitled.md";
    if (!name) {
        name = @"Untitled.md";
    }
    NSData *data = (bytes != NULL && len > 0) ? [NSData dataWithBytes:bytes length:(NSUInteger)len] : [NSData data];
    dispatch_async(dispatch_get_main_queue(), ^{
        [[FolioIosBridgeController shared] handleSaveFileBytesWithName:name data:data];
    });
}

static void host_set_theme(const char *hex_bg_utf8, bool is_dark) {
    NSString *hex = hex_bg_utf8 ? [NSString stringWithUTF8String:hex_bg_utf8] : @"";
    if (!hex) {
        hex = @"";
    }
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleSetThemeHex:hex isDark:(is_dark ? YES : NO)];
    });
}

static void host_open_url(const char *url_utf8) {
    if (!url_utf8) {
        return;
    }
    NSString *urlStr = [NSString stringWithUTF8String:url_utf8];
    if (!urlStr) {
        return;
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        [[FolioIosBridgeController shared] handleOpenUrl:urlStr];
    });
}

static void host_set_undo_state(bool can_undo, bool can_redo) {
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleSetUndoStateCanUndo:(can_undo ? YES : NO)
                                                             canRedo:(can_redo ? YES : NO)];
    });
}

static void host_set_theme_follows_system(bool follows_system) {
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleSetThemeFollowsSystem:(follows_system ? YES : NO)];
    });
}

static bool host_open_oauth_auth_sheet(
    const char *auth_url_utf8,
    const char *redirect_prefix_utf8
) {
    if (!auth_url_utf8 || !redirect_prefix_utf8) {
        return false;
    }
    NSString *authUrlStr = [NSString stringWithUTF8String:auth_url_utf8];
    NSString *redirectPrefix = [NSString stringWithUTF8String:redirect_prefix_utf8];
    if (authUrlStr.length == 0 || redirectPrefix.length == 0) {
        return false;
    }
    NSURL *authUrl = [NSURL URLWithString:authUrlStr];
    if (!authUrl || [authUrl.scheme caseInsensitiveCompare:@"https"] != NSOrderedSame) {
        return false;
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        [[FolioIosBridgeController shared] handleOpenOAuthAuthSheetWithURL:authUrlStr
                                                            redirectPrefix:redirectPrefix];
    });
    return true;
}

static void host_request_show_keyboard(void) {
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleRequestShowKeyboard];
    });
}

static void host_request_vsync_frame(void) {
    folio_run_on_main(^{
        [[FolioIosBridgeController shared] handleRequestVsyncFrame];
    });
}

void folio_ios_bridge_install(void) {
    [[FolioIosBridgeController shared] installObservers];
    FolioIosHostVtable vtable = {
        .set_ime_state = host_set_ime_state,
        .set_surrounding_text = host_set_surrounding_text,
        .clipboard_write = host_clipboard_write,
        .clipboard_read = host_clipboard_read,
        .free_host_string = host_free_host_string,
        .open_file_picker = host_open_file_picker,
        .save_file_bytes = host_save_file_bytes,
        .set_theme = host_set_theme,
        .open_url = host_open_url,
        .set_undo_state = host_set_undo_state,
        .set_theme_follows_system = host_set_theme_follows_system,
        .open_oauth_auth_sheet = host_open_oauth_auth_sheet,
        .request_show_keyboard = host_request_show_keyboard,
        .request_vsync_frame = host_request_vsync_frame,
    };
    folio_ios_register_host_callbacks(vtable);
}
