package rs.ytm.android;

/**
 * The app's activity: everything is in the Rust library (src/lib.rs), whose
 * {@code android_main} this class's superclass calls once it loads
 * {@code libytm_rs.so} (named by {@code android.app.lib_name} in the manifest).
 */
public class MainActivity extends com.google.androidgamesdk.GameActivity {
}