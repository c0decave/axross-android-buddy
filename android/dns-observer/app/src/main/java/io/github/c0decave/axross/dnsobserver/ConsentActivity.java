package io.github.c0decave.axross.dnsobserver;

import android.app.Activity;
import android.content.Intent;
import android.net.VpnService;
import android.os.Bundle;

/**
 * Android's VPN consent (VpnService.prepare), then the observer starts -
 * only when the phone's user has switched it on in {@link MainActivity},
 * no other app's VPN is active and the notification can be shown. These
 * are asked BEFORE prepare(): prepare() revokes another VPN on its own
 * (buddy review 2, N-M2). Otherwise the switch's screen is shown with the
 * reason. Opened by the shell only (DUMP), takes nothing from its intent.
 */
public final class ConsentActivity extends Activity {
    private static final int REQUEST = 1;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (savedInstanceState != null) {
            return;
        }
        String no = Guard.refusal(this);
        if (no != null) {
            DnsVpnService.lastStop = no;
            startActivity(new Intent(this, MainActivity.class));
            finish();
            return;
        }
        Intent ask = VpnService.prepare(this);
        if (ask == null) {
            onActivityResult(REQUEST, RESULT_OK, null);
        } else {
            startActivityForResult(ask, REQUEST);
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQUEST && resultCode == RESULT_OK && Guard.refusal(this) == null) {
            startForegroundService(new Intent(this, DnsVpnService.class));
        }
        finish();
    }
}
