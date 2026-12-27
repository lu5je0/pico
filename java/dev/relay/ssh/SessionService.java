package dev.relay.ssh;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;

public final class SessionService extends Service {
    private static final String CHANNEL="ssh";
    public int onStartCommand(Intent intent,int flags,int id){
        NotificationManager manager=getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(CHANNEL,"SSH 连接",NotificationManager.IMPORTANCE_LOW));
        PendingIntent open=PendingIntent.getActivity(this,0,
                new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT|Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE|PendingIntent.FLAG_UPDATE_CURRENT);
        startForeground(71,new Notification.Builder(this,CHANNEL).setSmallIcon(R.drawable.ic_terminal)
                .setContentTitle(getString(R.string.app_name)).setContentText("正在保持 SSH 会话，点按返回终端")
                .setContentIntent(open).setOngoing(true).setOnlyAlertOnce(true).build());
        return START_NOT_STICKY;
    }
    public IBinder onBind(Intent i){return null;}
}
