#import <UserNotifications/UserNotifications.h>
#import <Foundation/Foundation.h>

extern void pico_notify_result(uint64_t key, bool activated);

@interface PicoNotifications : NSObject <UNUserNotificationCenterDelegate>
@end

static PicoNotifications *delegate;
static NSString *scope;
static NSMutableDictionary<NSString *, UNNotificationRequest *> *waiting;
static BOOL authorized;

@implementation PicoNotifications
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completion {
    completion(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList |
               UNNotificationPresentationOptionSound);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))completion {
    NSDictionary *info = response.notification.request.content.userInfo;
    // Notifications left over from an earlier process cannot activate new tabs.
    if ([scope isEqual:info[@"scope"]]) {
        pico_notify_result([info[@"key"] unsignedLongLongValue],
                           [response.actionIdentifier isEqual:UNNotificationDefaultActionIdentifier]);
    }
    completion();
}
@end

void pico_notify_prepare(void) {
    if (!NSBundle.mainBundle.bundleIdentifier.length) return;
    delegate = [PicoNotifications new];
    scope = NSUUID.UUID.UUIDString;
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    center.delegate = delegate;
    UNNotificationCategory *category = [UNNotificationCategory
        categoryWithIdentifier:@"pico.terminal" actions:@[] intentIdentifiers:@[]
        options:UNNotificationCategoryOptionCustomDismissAction];
    [center setNotificationCategories:[NSSet setWithObject:category]];
}

static NSString *identifier(uint64_t key) {
    return [NSString stringWithFormat:@"%@.%llu", scope, (unsigned long long)key];
}

static void deliver(UNNotificationRequest *request) {
    [UNUserNotificationCenter.currentNotificationCenter addNotificationRequest:request
        withCompletionHandler:^(NSError *error) {
            if (error) {
                NSLog(@"pico notification: %@", error.localizedDescription);
                pico_notify_result([request.content.userInfo[@"key"] unsignedLongLongValue], false);
            }
        }];
}

void pico_notify_show(uint64_t key, const char *title, const char *body, bool silent) {
    if (!delegate) {
        NSLog(@"pico notifications require the app bundle");
        pico_notify_result(key, false);
        return;
    }
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = [NSString stringWithUTF8String:title];
    content.body = [NSString stringWithUTF8String:body];
    content.categoryIdentifier = @"pico.terminal";
    content.userInfo = @{@"scope":scope, @"key":@(key)};
    if (!silent) content.sound = UNNotificationSound.defaultSound;
    UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:identifier(key)
                                                                         content:content trigger:nil];
    if (authorized) { deliver(request); return; }
    // Ask only on the first actual notification. Updates and close requests
    // can arrive while the system permission sheet is still open.
    if (waiting) { waiting[request.identifier] = request; return; }
    waiting = [NSMutableDictionary dictionaryWithObject:request forKey:request.identifier];
    [UNUserNotificationCenter.currentNotificationCenter
        requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
        completionHandler:^(BOOL granted, NSError *error) {
            dispatch_async(dispatch_get_main_queue(), ^{
                authorized = granted;
                for (UNNotificationRequest *r in waiting.allValues) {
                    if (granted) deliver(r);
                    else pico_notify_result([r.content.userInfo[@"key"] unsignedLongLongValue], false);
                }
                waiting = nil;
            });
        }];
}

void pico_notify_close(uint64_t key) {
    NSString *name = identifier(key);
    [waiting removeObjectForKey:name];
    if (delegate) {
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        [center removePendingNotificationRequestsWithIdentifiers:@[name]];
        [center removeDeliveredNotificationsWithIdentifiers:@[name]];
    }
    pico_notify_result(key, false);
}
