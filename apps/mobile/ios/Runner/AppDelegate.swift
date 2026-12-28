import Flutter
import UIKit
import flutter_appauth
import flutter_secure_storage_darwin
import workmanager_apple

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    prepareBackgroundSync()
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
  }

  /// Lets iOS run the background sync (`lib/cloud/background_sync.dart`). It has to know the task
  /// before the app has launched, which is before Flutter registers the plugins.
  private func prepareBackgroundSync() {
    // The name and the interval are `regularSyncName` and `BackgroundSync.interval` in Dart.
    WorkmanagerPlugin.registerPeriodicTask(
      withIdentifier: "io.github.kevinmenden.rohditor.regular-sync",
      earliestBeginInSeconds: NSNumber(value: 4 * 60 * 60))
    // The task gets a Flutter engine of its own, with the plugins that the sync uses. Not with all
    // of them: WorkmanagerPlugin would send later work of the app to that engine, which is gone then.
    WorkmanagerPlugin.setPluginRegistrantCallback { registry in
      if let registrar = registry.registrar(forPlugin: "FlutterAppauthPlugin") {
        FlutterAppauthPlugin.register(with: registrar)
      }
      if let registrar = registry.registrar(forPlugin: "FlutterSecureStorageDarwinPlugin") {
        FlutterSecureStorageDarwinPlugin.register(with: registrar)
      }
    }
  }
}
