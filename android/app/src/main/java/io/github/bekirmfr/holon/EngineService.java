package io.github.bekirmfr.holon;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.ArrayDeque;
import java.util.HashMap;
import java.util.Map;

/**
 * Runs holon on the phone: `holon serve`, the same program a computer runs, as a child of this
 * foreground service, so it keeps answering while the app is closed.
 *
 * holon is packed in the APK as lib/arm64-v8a/libholon.so (app/build.gradle). Android unpacks it
 * into the app's native-library folder, which is read-only and the one place Android 10 and
 * newer let an app start a program from: nothing is downloaded, and nothing writable is run.
 *
 * It listens on 127.0.0.1 at a port picked once, free when picked, and kept (port): 127.0.0.1 is
 * shared by every app on the phone, so the usual 7420 may be another holon's (one in Termux), and
 * the port can't change after, since the editor's sign-in is kept per address.
 *
 * Everything holon keeps is in the app's private storage (HOLON_HOME), so it goes when the app is
 * uninstalled. The first admin is set up with a code this service makes and keeps (setup-code),
 * given to holon as HOLON_SETUP_CODE, so the app can show it.
 */
public final class EngineService extends Service {

    private static final String ACTION_STOP = "io.github.bekirmfr.holon.STOP";
    private static final String CHANNEL = "engine";
    private static final int NOTIFICATION = 1;
    private static final int KEPT_LINES = 300;

    /** What holon is doing, read by the activity. */
    enum State { STOPPED, STARTING, RUNNING, EXITED }

    private static volatile State state = State.STOPPED;
    private static volatile String exitedWith = "";
    private static final ArrayDeque<String> output = new ArrayDeque<>();

    private Process process;
    private PowerManager.WakeLock wakeLock;

    static State state() {
        return state;
    }

    static String exitedWith() {
        return exitedWith;
    }

    /** The last lines holon wrote, oldest first. */
    static String output() {
        synchronized (output) {
            // Not String.join, which Android has only from 8.
            StringBuilder text = new StringBuilder();
            for (String line : output) {
                if (text.length() > 0) text.append('\n');
                text.append(line);
            }
            return text.toString();
        }
    }

    private static void said(String line) {
        synchronized (output) {
            output.addLast(line);
            while (output.size() > KEPT_LINES) output.removeFirst();
        }
    }

    static void start(Context context) {
        Intent intent = new Intent(context, EngineService.class);
        if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent);
        else context.startService(intent);
    }

    /** The code that sets up this phone's first admin: made once, then kept. */
    static String setupCode(Context context) {
        return kept(context, "setup-code", () -> {
            // As holon makes its own (accounts.rs, new_setup_code): 8 letters and digits that
            // can't be misread, as XXXX-XXXX.
            String alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
            SecureRandom random = new SecureRandom();
            StringBuilder code = new StringBuilder();
            for (int i = 0; i < 8; i++) {
                if (i == 4) code.append('-');
                code.append(alphabet.charAt(random.nextInt(alphabet.length())));
            }
            return code.toString();
        });
    }

    /** Where holon listens: 127.0.0.1 and a port the phone gave as free the first time, then kept. */
    static String address(Context context) {
        return "127.0.0.1:" + kept(context, "port", () -> {
            try (ServerSocket socket = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
                return Integer.toString(socket.getLocalPort());
            }
        });
    }

    static String url(Context context) {
        return "http://" + address(context) + "/";
    }

    private interface Maker {
        String make() throws IOException;
    }

    private static final Map<String, String> keptValues = new HashMap<>();

    /**
     * The value kept in the app's file `name`, made by `maker` the first time; read once, then
     * held. Plain streams, not java.nio.file, which Android has only from 8.
     */
    private static synchronized String kept(Context context, String name, Maker maker) {
        String held = keptValues.get(name);
        if (held != null) return held;
        File file = new File(context.getFilesDir(), name);
        try {
            String value = "";
            if (file.exists()) {
                try (BufferedReader in = new BufferedReader(new InputStreamReader(new FileInputStream(file), StandardCharsets.UTF_8))) {
                    String line = in.readLine();
                    if (line != null) value = line.trim();
                }
            }
            if (value.isEmpty()) {
                value = maker.make();
                try (FileOutputStream out = new FileOutputStream(file)) {
                    out.write(value.getBytes(StandardCharsets.UTF_8));
                }
            }
            keptValues.put(name, value);
            return value;
        } catch (IOException e) {
            throw new IllegalStateException("can't keep " + name + ": " + e.getMessage(), e);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            stopSelf();
            return START_NOT_STICKY;
        }
        Notification notification = notification("Running on " + address(this));
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTIFICATION, notification);
        }
        synchronized (this) {
            if (process == null) launch();
        }
        return START_STICKY;
    }

    private void launch() {
        File program = new File(getApplicationInfo().nativeLibraryDir, "libholon.so");
        File home = new File(getFilesDir(), "holon");
        //noinspection ResultOfMethodCallIgnored
        home.mkdirs();
        String address = address(this);
        ProcessBuilder builder = new ProcessBuilder(program.getAbsolutePath(), "serve", "--at", address)
                .directory(home)
                .redirectErrorStream(true);
        Map<String, String> env = builder.environment();
        env.put("HOME", getFilesDir().getAbsolutePath());
        env.put("HOLON_HOME", home.getAbsolutePath());
        env.put("TMPDIR", getCacheDir().getAbsolutePath());
        env.put("HOLON_SETUP_CODE", setupCode(this));
        state = State.STARTING;
        exitedWith = "";
        said("holon: starting " + program.getName() + " serve --at " + address);
        try {
            process = builder.start();
        } catch (IOException e) {
            exited("couldn't start: " + e.getMessage());
            return;
        }
        PowerManager power = (PowerManager) getSystemService(POWER_SERVICE);
        wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "holon:engine");
        wakeLock.acquire();
        Process started = process;
        Thread reader = new Thread(() -> {
            try (BufferedReader lines = new BufferedReader(new InputStreamReader(started.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = lines.readLine()) != null) said(line);
            } catch (IOException ignored) {
                // The stream closes as the program ends; waitFor below says how.
            }
            try {
                int code = started.waitFor();
                synchronized (this) {
                    if (process == started) exited("exited with code " + code);
                }
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }, "holon-output");
        reader.setDaemon(true);
        reader.start();
        state = State.RUNNING;
    }

    /** holon ended without being stopped: said, and the notification says so too. */
    private void exited(String how) {
        process = null;
        state = State.EXITED;
        exitedWith = how;
        said("holon: " + how);
        releaseWakeLock();
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.notify(NOTIFICATION, notification("Stopped: " + how));
        stopForeground(STOP_FOREGROUND_DETACH);
        stopSelf();
    }

    @Override
    public void onDestroy() {
        synchronized (this) {
            if (process != null) {
                Process running = process;
                process = null;
                running.destroy();
                state = State.STOPPED;
                said("holon: stopped");
            }
        }
        releaseWakeLock();
        super.onDestroy();
    }

    private void releaseWakeLock() {
        if (wakeLock != null && wakeLock.isHeld()) wakeLock.release();
        wakeLock = null;
    }

    private Notification notification(String text) {
        NotificationManager manager = getSystemService(NotificationManager.class);
        Notification.Builder builder;
        if (Build.VERSION.SDK_INT >= 26) {
            manager.createNotificationChannel(new NotificationChannel(CHANNEL, "Holon server", NotificationManager.IMPORTANCE_LOW));
            builder = new Notification.Builder(this, CHANNEL);
        } else {
            builder = new Notification.Builder(this);
        }
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        PendingIntent stop = PendingIntent.getService(this, 1, new Intent(this, EngineService.class).setAction(ACTION_STOP), PendingIntent.FLAG_IMMUTABLE);
        return builder
                .setSmallIcon(R.drawable.ic_holon)
                .setContentTitle("Holon")
                .setContentText(text)
                .setContentIntent(open)
                .setOngoing(true)
                .addAction(new Notification.Action.Builder((android.graphics.drawable.Icon) null, "Stop", stop).build())
                .build();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
