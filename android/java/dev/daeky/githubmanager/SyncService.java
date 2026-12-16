package dev.daeky.githubmanager;

import android.app.Notification;
import android.app.Service;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Foreground service that keeps the process alive while a publish job runs.
 * The actual work is done by the Rust thread in the same process; this service
 * only shows the ongoing notification and prevents Android from suspending the
 * app when it goes to the background.
 */
public final class SyncService extends Service {
    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String text = intent != null ? intent.getStringExtra("text") : null;
        if (text == null || text.isEmpty()) {
            text = "Başlatılıyor...";
        }
        Notification notification = Platform.buildNotification(
                this,
                Platform.CHANNEL_PROGRESS,
                "Public repoya yayınlanıyor",
                text,
                true);
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(
                    Platform.NOTIFY_RUNNING,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(Platform.NOTIFY_RUNNING, notification);
        }
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
