plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

android {
    namespace = "io.github.kevinmenden.rohditor_mobile"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "io.github.kevinmenden.rohditor_mobile"
        // You can update the following values to match your application needs.
        // For more information, see: https://flutter.dev/to/review-gradle-config.
        minSdk = flutter.minSdkVersion
        targetSdk = flutter.targetSdkVersion
        // Uses the version code from pubspec.yaml. When using split APKs, 1000 * ABI_VERSION
        // is added automatically by Flutter. (https://developer.android.com/studio/build/configure-apk-splits#configure-APK-versions)
        // You can force using the value of versionCode by specifying the `-P force-version-code-ignoring-abi=true`
        // flag during build.
        versionCode = flutter.versionCode
        versionName = flutter.versionName
        // Opens the app again after the sign-in to OneDrive (lib/cloud/onedrive_config.dart).
        manifestPlaceholders["appAuthRedirectScheme"] = "io.github.kevinmenden.rohditor"
    }

    buildTypes {
        release {
            // TODO: Add your own signing config for the release build.
            // Signing with the debug keys for now, so `flutter run --release` works.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}

// The Rust library, built by cargo-ndk for the ABIs that Flutter asks for (`flutter run` asks only
// for the ABI of the connected device). Always a release build: image code is too slow in debug.
val rustAbis = mapOf("android-arm64" to "arm64-v8a", "android-x64" to "x86_64")
val rustLibraries = layout.buildDirectory.dir("rustJniLibs")
val buildRust = tasks.register<Exec>("buildRust") {
    val platforms = (findProperty("target-platform") as String?)?.split(",") ?: rustAbis.keys
    val abis = platforms.mapNotNull { rustAbis[it] }
    val output = rustLibraries.get().asFile
    workingDir = file("../../rust")
    environment("ANDROID_NDK_HOME", androidComponents.sdkComponents.ndkDirectory.get().asFile.path)
    commandLine(
        listOf("cargo", "ndk", "--platform", flutter.minSdkVersion.toString(), "-o", output.path) +
            abis.flatMap { listOf("-t", it) } +
            listOf("build", "--release", "--locked"),
    )
    // Drop the libraries of ABIs an earlier build asked for.
    doFirst { output.deleteRecursively() }
}
android.sourceSets["main"].jniLibs.srcDir(rustLibraries.get().asFile)
tasks.named("preBuild") { dependsOn(buildRust) }

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}
