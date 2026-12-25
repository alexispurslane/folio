#import <Foundation/Foundation.h>
#import "FolioIosBridge.h"

static NSString *folio_resolve_sandbox_dir(NSSearchPathDirectory searchDir, NSString *fallbackName) {
    NSArray<NSString *> *paths = NSSearchPathForDirectoriesInDomains(searchDir, NSUserDomainMask, YES);
    NSString *resolved = paths.firstObject;
    if (resolved.length == 0) {
        resolved = [NSTemporaryDirectory() stringByAppendingPathComponent:fallbackName];
    }
    [[NSFileManager defaultManager] createDirectoryAtPath:resolved
                              withIntermediateDirectories:YES
                                               attributes:nil
                                                    error:nil];
    return resolved;
}

int main(int argc, char *argv[]) {
    (void)argc;
    (void)argv;
    @autoreleasepool {
        NSString *bundleResourceDir = NSBundle.mainBundle.resourcePath ?: @"";
        NSString *appSupportDir = folio_resolve_sandbox_dir(NSApplicationSupportDirectory, @"folio-support");
        NSString *documentsDir = folio_resolve_sandbox_dir(NSDocumentDirectory, @"folio-documents");
        NSString *cacheDir = folio_resolve_sandbox_dir(NSCachesDirectory, @"folio-cache");

        folio_ios_bridge_install();
        folio_ios_main(
            bundleResourceDir.UTF8String,
            appSupportDir.UTF8String,
            documentsDir.UTF8String,
            cacheDir.UTF8String
        );
    }
    return 0;
}
