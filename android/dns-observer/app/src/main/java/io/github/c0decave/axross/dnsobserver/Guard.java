package io.github.c0decave.axross.dnsobserver;

import android.Manifest;
import android.app.NotificationManager;
import android.content.Context;
import android.content.pm.PackageManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.os.Process;

/**
 * What must hold before the observer may start (buddy review 2), asked
 * before Android's VPN consent - `VpnService.prepare()` itself revokes
 * another app's VPN without a word, so it is never called while one runs:
 *
 * <ul>
 *   <li>no other app's VPN is active (N-M2): the user's WireGuard and the
 *       like are never torn down;</li>
 *   <li>the app may post its notification (N-M3): on Android 13+ that is
 *       a permission the user gives; without it the observer would run
 *       with no "on" notice and no Stop - it does not start.</li>
 * </ul>
 */
final class Guard {
    private Guard() {
    }

    /** Whether a VPN that is not this app's is active. */
    static boolean foreignVpnActive(Context c) {
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        if (cm == null) {
            return false;
        }
        int me = Process.myUid();
        for (Network n : cm.getAllNetworks()) {
            NetworkCapabilities caps = cm.getNetworkCapabilities(n);
            if (caps == null || !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                continue;
            }
            // (Android tells a VPN's owner only to that owner: a VPN whose
            // owner is not said is someone else's)
            // (getOwnerUid is API 29, the app's minimum: review 3, J7)
            if (Build.VERSION.SDK_INT < 29 || caps.getOwnerUid() != me) {
                return true;
            }
        }
        return false;
    }

    /** Whether the app's notification can be shown. */
    static boolean notificationsAllowed(Context c) {
        if (Build.VERSION.SDK_INT >= 33
                && c.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            return false;
        }
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        if (nm == null || !nm.areNotificationsEnabled()) {
            return false;
        }
        // the observer's own category may be blocked while the app's are
        // on (review 3, J1)
        android.app.NotificationChannel ch = nm.getNotificationChannel(DnsVpnService.CHANNEL);
        return ch == null || ch.getImportance() != NotificationManager.IMPORTANCE_NONE;
    }

    /** Why the observer must not start now, or null. */
    static String refusal(Context c) {
        if (!MainActivity.allowed(c)) {
            return "switched off on the phone";
        }
        if (foreignVpnActive(c)) {
            return "another VPN is active: the observer does not replace it";
        }
        if (!notificationsAllowed(c)) {
            return "notifications are off for the observer: it does not run unseen";
        }
        return null;
    }
}
