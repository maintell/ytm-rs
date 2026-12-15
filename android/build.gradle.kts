// The app's Rust side is built first, into app/src/main/jniLibs:
//   cargo ndk -t arm64-v8a -p 26 -o android/app/src/main/jniLibs build --release
plugins {
    id("com.android.application") version "8.3.2" apply false
}