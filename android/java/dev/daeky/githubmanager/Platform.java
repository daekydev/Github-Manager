package dev.daeky.githubmanager;

import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;

/**
 * Small Android platform bridge used by the Rust code through JNI.
 * Contains no UI: only clipboard access, notification channels and the
 * foreground sync service control.
 */
public final class Platform {
    public static final String CHANNEL_PROGRESS = "sync_progress";
    public static final String CHANNEL_RESULT = "sync_result";
    public static final int NOTIFY_RUNNING = 1001;
    public static final int NOTIFY_DONE = 1002;

    private Platform() {}

    public static void ensureChannels(Context context) {
        NotificationManager manager =
                (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager == null) {
            return;
        }
        if (manager.getNotificationChannel(CHANNEL_PROGRESS) == null) {
            NotificationChannel progress = new NotificationChannel(
                    CHANNEL_PROGRESS,
                    "Yayın ilerlemesi",
                    NotificationManager.IMPORTANCE_LOW);
            progress.setDescription("Geliştirme reposundan public repoya yayın durumu");
            progress.setShowBadge(false);
            manager.createNotificationChannel(progress);
        }
        if (manager.getNotificationChannel(CHANNEL_RESULT) == null) {
            NotificationChannel result = new NotificationChannel(
                    CHANNEL_RESULT,
                    "Yayın sonucu",
                    NotificationManager.IMPORTANCE_DEFAULT);
            result.setDescription("Tamamlanan veya hata veren yayın bildirimleri");
            manager.createNotificationChannel(result);
        }
    }

    public static String getClipboard(Context context) {
        try {
            ClipboardManager manager =
                    (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (manager == null) {
                return "";
            }
            ClipData clip = manager.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return "";
            }
            CharSequence text = clip.getItemAt(0).coerceToText(context);
            return text == null ? "" : text.toString();
        } catch (Exception err) {
            return "";
        }
    }

    public static void setClipboard(Context context, String text) {
        try {
            ClipboardManager manager =
                    (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (manager == null) {
                return;
            }
            manager.setPrimaryClip(
                    ClipData.newPlainText("GitHub Manager", text == null ? "" : text));
        } catch (Exception ignored) {
            // Clipboard access can be denied while the app is not in the foreground.
        }
    }

    public static void requestNotificationPermission(Context context) {
        if (Build.VERSION.SDK_INT < 33) {
            return;
        }
        try {
            if (context.checkSelfPermission("android.permission.POST_NOTIFICATIONS")
                    == PackageManager.PERMISSION_GRANTED) {
                return;
            }
            if (context instanceof Activity) {
                ((Activity) context).requestPermissions(
                        new String[] {"android.permission.POST_NOTIFICATIONS"}, 4101);
            }
        } catch (Exception ignored) {
            // The notification is still shown in the task manager without the permission.
        }
    }

    public static void startSync(Context context, String text) {
        ensureChannels(context);
        requestNotificationPermission(context);
        Intent intent = new Intent(context, SyncService.class);
        intent.putExtra("text", text == null || text.isEmpty() ? "Başlatılıyor..." : text);
        if (Build.VERSION.SDK_INT >= 26) {
            context.startForegroundService(intent);
        } else {
            context.startService(intent);
        }
    }

    public static void updateSyncProgress(Context context, String title, String text) {
        NotificationManager manager =
                (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager == null) {
            return;
        }
        try {
            manager.notify(
                    NOTIFY_RUNNING,
                    buildNotification(context, CHANNEL_PROGRESS, title, text, true));
        } catch (SecurityException ignored) {
            // Notifications are blocked by the user.
        }
    }

    public static void finishSync(Context context, boolean ok, String title, String text) {
        NotificationManager manager =
                (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager != null) {
            manager.cancel(NOTIFY_RUNNING);
            try {
                manager.notify(
                        NOTIFY_DONE,
                        buildNotification(context, CHANNEL_RESULT, title, text, false));
            } catch (SecurityException ignored) {
                // Notifications are blocked by the user.
            }
        }
        try {
            context.stopService(new Intent(context, SyncService.class));
        } catch (Exception ignored) {
            // Service already stopped.
        }
    }

    static Notification buildNotification(
            Context context,
            String channelId,
            String title,
            String text,
            boolean ongoing) {
        ensureChannels(context);
        String safeTitle = title == null || title.isEmpty() ? "GitHub Manager" : title;
        String safeText = text == null ? "" : text;

        Intent launch = context.getPackageManager().getLaunchIntentForPackage(context.getPackageName());
        PendingIntent pending = null;
        if (launch != null) {
            launch.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT;
            if (Build.VERSION.SDK_INT >= 23) {
                flags |= PendingIntent.FLAG_IMMUTABLE;
            }
            pending = PendingIntent.getActivity(context, 0, launch, flags);
        }

        Notification.Builder builder = new Notification.Builder(context, channelId)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentTitle(safeTitle)
                .setContentText(safeText)
                .setStyle(new Notification.BigTextStyle().bigText(safeText))
                .setAutoCancel(!ongoing)
                .setOngoing(ongoing)
                .setOnlyAlertOnce(ongoing);
        if (pending != null) {
            builder.setContentIntent(pending);
        }
        return builder.build();
    }
}
