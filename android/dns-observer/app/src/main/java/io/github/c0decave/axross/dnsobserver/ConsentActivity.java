package io.github.c0decave.axross.dnsobserver;

import android.app.Activity;
import android.content.Intent;
import android.net.VpnService;
import android.os.Bundle;

/**
 * Android's VPN consent (VpnService.prepare), then the observer starts.
 * Opened by the shell only (DUMP), takes nothing from its intent.
 */
public final class ConsentActivity extends Activity {
    private static final int REQUEST = 1;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (savedInstanceState != null) {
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
        if (requestCode == REQUEST && resultCode == RESULT_OK) {
            startService(new Intent(this, DnsVpnService.class));
        }
        finish();
    }
}
