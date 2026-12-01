package io.github.c0decave.axross.dnsobserver;

import android.Manifest;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;

/**
 * The phone-side switch (buddy review 1, M15): the observer never starts
 * unless it is on, and switching it off stops it. The switch ignores taps
 * while another window covers it (tapjacking). It is consent UX on the
 * phone, not a boundary against the computer: an ADB shell can tap it like
 * a finger can (docs: SPEC.md, "Opt-in and visibility").
 */
public final class MainActivity extends Activity {
    static boolean allowed(Context c) {
        return c.getSharedPreferences(DnsVpnService.PREFS, MODE_PRIVATE)
                .getBoolean(DnsVpnService.ALLOWED, false);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        int pad = (int) (16 * getResources().getDisplayMetrics().density);
        box.setPadding(pad, pad, pad, pad);
        TextView what = new TextView(this);
        what.setText("While on, this phone's DNS queries (which names its apps look up) are "
                + "shown to the computer it is connected to over ADB. Nothing is stored "
                + "on the phone. Android's key icon and a notification show when it runs.");
        box.addView(what);
        Switch sw = new Switch(this);
        sw.setText("Let the computer see this phone's DNS queries");
        sw.setChecked(allowed(this));
        sw.setFilterTouchesWhenObscured(true);
        sw.setOnCheckedChangeListener((b, on) -> {
            getSharedPreferences(DnsVpnService.PREFS, MODE_PRIVATE)
                    .edit()
                    .putBoolean(DnsVpnService.ALLOWED, on)
                    .apply();
            // the notification is part of the deal: asked for with the
            // switch (Android 13+; review 2, N-M3)
            if (on && android.os.Build.VERSION.SDK_INT >= 33
                    && !Guard.notificationsAllowed(this)) {
                requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
            }
            if (!on) {
                startService(new Intent(this, DnsVpnService.class)
                        .setAction(DnsVpnService.ACTION_STOP));
            }
        });
        box.addView(sw, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        TextView last = new TextView(this);
        String why = DnsVpnService.lastStop;
        last.setText(why.isEmpty() ? "" : "Last stopped: " + why);
        box.addView(last);
        if (!Guard.notificationsAllowed(this)) {
            TextView note = new TextView(this);
            note.setText("Notifications are off for this app: the observer does not run "
                    + "without its notification (allow them, or turn the switch on again).");
            box.addView(note);
        }
        setContentView(box);
    }
}
