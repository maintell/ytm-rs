// The Android shell: `com.google.androidgamesdk.GameActivity` (the Java side of the
// android-activity crate's game-activity support) reads `android.app.lib_name` from the
// manifest, loads that library, and calls the `android_main` it exports.
plugins {
    id("com.android.application")
}

android {
    namespace = "rs.ytm.android"
    compileSdk = 34

    defaultConfig {
        applicationId = "rs.ytm.android"
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "0.4.2"
        // Only what the build makes: `cargo ndk -t arm64-v8a` (add x86_64 for an emulator).
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs")

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the debug key so the APK installs as it is; a release build
            // for other people needs a key of its own, kept out of the repository.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        // The game-activity library ships its own copy of the C glue's symbols; the app's
        // library is the one loaded, so there is nothing to strip.
        jniLibs.useLegacyPackaging = false
    }
}

dependencies {
    implementation("androidx.games:games-activity:4.4.0")
    // GameActivity is an AppCompatActivity: its theme comes from here.
    implementation("androidx.appcompat:appcompat:1.6.1")
}