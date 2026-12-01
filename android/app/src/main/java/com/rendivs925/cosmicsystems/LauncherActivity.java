package com.rendivs925.cosmicsystems;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.os.Bundle;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * Startup chooser.
 *
 * <p>A plain Android activity, not a Bevy app: it starts {@link MainActivity}
 * with the {@code mode} extra and finishes. Starting a second Bevy activity in
 * the same process would not re-run the native entry, and scheduling a process
 * restart made the user close and reopen the app.
 */
public class LauncherActivity extends Activity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setGravity(Gravity.CENTER);
        root.setBackgroundColor(Color.rgb(2, 3, 6));
        int pad = dp(24);
        root.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText("COSMIC SYSTEMS");
        title.setTextColor(Color.rgb(220, 230, 245));
        title.setTextSize(28f);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setGravity(Gravity.CENTER);
        root.addView(title);

        TextView subtitle = new TextView(this);
        subtitle.setText("Choose a simulation");
        subtitle.setTextColor(Color.rgb(140, 155, 180));
        subtitle.setTextSize(14f);
        subtitle.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams subtitleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT);
        subtitleParams.topMargin = dp(4);
        subtitleParams.bottomMargin = dp(20);
        root.addView(subtitle, subtitleParams);

        root.addView(menuButton("Explore the solar system", "solar"));
        root.addView(menuButton("Fly a rocket", "rocket"));
        setContentView(root);
    }

    private Button menuButton(String label, String mode) {
        Button button = new Button(this);
        button.setText(label);
        button.setAllCaps(false);
        button.setTextSize(16f);
        button.setTextColor(Color.rgb(220, 230, 245));
        button.setBackgroundColor(Color.rgb(30, 42, 64));
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(dp(320), dp(56));
        params.topMargin = dp(8);
        button.setLayoutParams(params);
        button.setOnClickListener(view -> launch(mode));
        return button;
    }

    private void launch(String mode) {
        Intent intent = new Intent(this, MainActivity.class);
        intent.putExtra("mode", mode);
        startActivity(intent);
        finish();
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
