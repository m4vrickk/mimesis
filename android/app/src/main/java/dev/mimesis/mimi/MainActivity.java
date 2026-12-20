package dev.mimesis.mimi;

import android.os.Bundle;

import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.google.androidgamesdk.GameActivity;

/**
 * Hosts the Rust browser. GameActivity owns the InputConnection, so the system keyboard
 * (Gboard or any other) talks to the text fields in the app natively.
 */
public class MainActivity extends GameActivity {
    static {
        System.loadLibrary("mimesis");
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        // Draw under the status and navigation bars; the engine lays out around the real insets.
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        super.onCreate(savedInstanceState);
        WindowInsetsControllerCompat c = WindowCompat.getInsetsController(getWindow(), getWindow().getDecorView());
        c.setAppearanceLightStatusBars(false);
        c.setAppearanceLightNavigationBars(false);
    }
}
