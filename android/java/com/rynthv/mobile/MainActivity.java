package com.rynthv.mobile;

import android.app.NativeActivity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.DocumentsContract;
import android.text.InputType;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

/**
 * RynthV 的宿主 Activity。
 *
 * 只是给 android-activity 的 NativeActivity 套一层壳，目的是拿到两件 native 侧
 * 做不到的事：
 * 1. 在主线程申请存储权限（native 线程调 requestPermissions 会被系统拒）；
 * 2. 用系统文件管理器（SAF）选目录，把 content:// 的 tree Uri 还原成真实路径。
 *
 * native 侧只读两个静态字段：pickedPath / pickError。
 */
public class MainActivity extends NativeActivity {
    private static final int REQ_PERMISSION = 0x5259;
    private static final int REQ_TREE = 0x525a;
    private static final int REQ_FILE = 0x525b;

    public static volatile String pickedPath = "";
    public static volatile String pickError = "";
    /** 从系统文件选择器拿到的文件，已复制到应用缓存，返回的是真实路径。 */
    public static volatile String pickedFilePath = "";
    public static volatile int permissionResult = -1;

    // ---- 系统输入法（编辑歌词用）----
    // 做法：native 侧把「要编辑的歌词 + 递增序号」写进 files/RynthV/ime_request.txt，
    // Java 侧的看门线程每 120 ms 读一次，有新的序号就弹一个真正的 EditText 对话框，
    // 由系统输入法接管（中文、假名都走系统候选词）。用户点确定/取消后，结果写进
    // files/RynthV/ime_result.txt。原生线程不参与 UI，也不依赖 JNI 调用是否成功。
    public static volatile String imeText = "";
    public static volatile boolean imeFinished = false;
    public static volatile boolean imeCommit = false;
    public static volatile boolean imeActive = false;

    private static final Object imeLock = new Object();
    private static int lastImeSeq = 0;

    private static android.app.AlertDialog imeDialog;
    private static EditText imeField;

    /** 看门线程：native 侧只写文件，弹窗由这里负责，绕开 JNI 线程限制。 */
    /** 启动时记住已有的序号：残留的旧请求不该弹窗（序号没变就不算新请求）。 */
    private static void primeImeSeq() {
        try {
            java.io.File directory = imeDirectory();
            if (directory == null) {
                return;
            }
            java.io.File request = new java.io.File(directory, "ime_request.txt");
            if (!request.exists()) {
                return;
            }
            String content =
                    new String(
                            java.nio.file.Files.readAllBytes(request.toPath()),
                            java.nio.charset.Charset.forName("UTF-8"));
            int newline = content.indexOf('\n');
            String seqText = (newline < 0) ? content : content.substring(0, newline);
            synchronized (imeLock) {
                lastImeSeq = Integer.parseInt(seqText.trim());
            }
            dismissIme();
            request.delete();
            jlog("忽略残留的键盘请求 seq=" + lastImeSeq);
        } catch (Throwable ignored) {
        }
    }

    private static void startImeWatcher() {
        primeImeSeq();
        Thread thread =
                new Thread(
                        new Runnable() {
                            @Override
                            public void run() {
                                while (true) {
                                    try {
                                        Thread.sleep(120);
                                    } catch (Throwable stop) {
                                        return;
                                    }
                                    try {
                                        scanImeRequest();
                                    } catch (Throwable ignored) {
                                    }
                                }
                            }
                        },
                        "rynthv-ime-watch");
        thread.setDaemon(true);
        thread.start();
    }

    private static java.io.File imeDirectory() {
        MainActivity activity = instance;
        if (activity == null) {
            return null;
        }
        java.io.File directory = new java.io.File(activity.getFilesDir(), "RynthV");
        if (!directory.exists()) {
            directory.mkdirs();
        }
        return directory;
    }

    /** 读一次请求文件；序号变大就安排弹窗。JNI 直接调用也走这一条路径。 */
    private static void scanImeRequest() {
        final MainActivity activity = instance;
        if (activity == null) {
            return;
        }
        java.io.File directory = imeDirectory();
        if (directory == null) {
            return;
        }
        java.io.File request = new java.io.File(directory, "ime_request.txt");
        if (!request.exists()) {
            return;
        }
        String content;
        try {
            content =
                    new String(
                            java.nio.file.Files.readAllBytes(request.toPath()),
                            java.nio.charset.Charset.forName("UTF-8"));
        } catch (Throwable error) {
            return;
        }
        int newline = content.indexOf('\n');
        String seqText = (newline < 0) ? content : content.substring(0, newline);
        final String text = (newline < 0) ? "" : content.substring(newline + 1);
        final int seq;
        try {
            seq = Integer.parseInt(seqText.trim());
        } catch (Throwable error) {
            return;
        }
        synchronized (imeLock) {
            if (seq <= lastImeSeq) {
                return;
            }
            lastImeSeq = seq;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        showImeDialog(activity, text, seq);
                    }
                });
    }

    /** native 侧的快路径：写完请求文件后顺手叫一声，省掉最多 120 ms 的轮询延迟。 */
    public static void startTextInput(final String initial) {
        final MainActivity activity = instance;
        if (activity == null) {
            jlog("startTextInput：instance 为空");
            return;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            jlog("startTextInput 被调用");
                            scanImeRequest();
                        } catch (Throwable error) {
                            jlog("startTextInput 失败：" + error);
                        }
                    }
                });
    }

    private static void showImeDialog(
            final MainActivity activity, final String initial, final int seq) {
        try {
            jlog("showImeDialog seq=" + seq + " 初始文字=" + initial);
            dismissIme();
            final EditText field = new EditText(activity);
            field.setSingleLine(true);
            field.setTextSize(22f);
            field.setText(initial == null ? "" : initial);
            field.setSelection(field.getText().length());
            field.setInputType(InputType.TYPE_CLASS_TEXT);
            field.setImeOptions(EditorInfo.IME_ACTION_DONE);
            imeField = field;
            imeText = initial == null ? "" : initial;
            imeFinished = false;
            imeCommit = false;
            imeActive = true;
            imeDialog =
                    new android.app.AlertDialog.Builder(activity)
                            .setTitle("编辑歌词")
                            .setView(field)
                            .setPositiveButton(
                                    "确定",
                                    new android.content.DialogInterface.OnClickListener() {
                                        @Override
                                        public void onClick(
                                                android.content.DialogInterface d, int which) {
                                            String value = field.getText().toString();
                                            imeText = value;
                                            imeCommit = true;
                                            imeFinished = true;
                                            imeActive = false;
                                            imeField = null;
                                            writeImeResult(seq, true, value);
                                        }
                                    })
                            .setNegativeButton(
                                    "取消",
                                    new android.content.DialogInterface.OnClickListener() {
                                        @Override
                                        public void onClick(
                                                android.content.DialogInterface d, int which) {
                                            imeCommit = false;
                                            imeFinished = true;
                                            imeActive = false;
                                            imeField = null;
                                            writeImeResult(seq, false, "");
                                        }
                                    })
                            .setOnCancelListener(
                                    new android.content.DialogInterface.OnCancelListener() {
                                        @Override
                                        public void onCancel(android.content.DialogInterface d) {
                                            imeCommit = false;
                                            imeFinished = true;
                                            imeActive = false;
                                            imeField = null;
                                            writeImeResult(seq, false, "");
                                        }
                                    })
                            .create();
            android.view.Window window = imeDialog.getWindow();
            if (window != null) {
                window.setSoftInputMode(
                        android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                                | android.view.WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
            }
            imeDialog.show();
            jlog("对话框已 show");
            field.setFocusableInTouchMode(true);
            field.requestFocus();
            // 有些 ROM 首次 showSoftInput 会被窗口焦点吞掉，隔一会儿再补两次。
            attemptShowKeyboard(field, 120);
            attemptShowKeyboard(field, 500);
            verifyKeyboardOrFallback(field, seq);
        } catch (Throwable error) {
            jlog("showImeDialog 失败：" + error);
            imeFinished = true;
            imeCommit = false;
            imeActive = false;
            writeImeResult(seq, false, "");
        }
    }

    private static void attemptShowKeyboard(final EditText field, long delay) {
        field.postDelayed(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            InputMethodManager manager = inputMethod();
                            manager.showSoftInput(field, InputMethodManager.SHOW_IMPLICIT);
                            jlog("请求输入法，isActive=" + manager.isActive(field));
                        } catch (Throwable error) {
                            jlog("请求输入法失败：" + error);
                        }
                    }
                },
                delay);
    }

    /** 1.1 秒还没拿到输入法，就不再指望这个对话框，改走独立窗口的输入页。 */
    private static void verifyKeyboardOrFallback(final EditText field, final int seq) {
        field.postDelayed(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            InputMethodManager manager = inputMethod();
                            if (manager != null && manager.isActive(field)) {
                                return;
                            }
                            jlog("对话框没拿到输入法，改用独立输入页");
                            dismissIme();
                            launchLyricInput(seq);
                        } catch (Throwable error) {
                            jlog("切换独立输入页失败：" + error);
                        }
                    }
                },
                1100);
    }

    private static int fallbackSeq = 0;

    private static void launchLyricInput(final int seq) {
        final MainActivity activity = instance;
        if (activity == null || seq == fallbackSeq) {
            return;
        }
        fallbackSeq = seq;
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            Intent intent = new Intent(activity, LyricInputActivity.class);
                            intent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
                            activity.startActivity(intent);
                            jlog("已启动独立输入页 seq=" + seq);
                        } catch (Throwable error) {
                            jlog("启动独立输入页失败：" + error);
                        }
                    }
                });
    }

    static void writeImeResult(int seq, boolean commit, String text) {
        try {
            java.io.File directory = imeDirectory();
            if (directory == null) {
                return;
            }
            java.io.File target = new java.io.File(directory, "ime_result.txt");
            java.io.File staging = new java.io.File(directory, "ime_result.tmp");
            String body = seq + "\t" + (commit ? "1" : "0") + "\n" + text;
            java.io.FileOutputStream output = new java.io.FileOutputStream(staging);
            output.write(body.getBytes("UTF-8"));
            output.flush();
            output.close();
            if (!staging.renameTo(target)) {
                // 目标已存在时某些文件系统会拒绝改名，先删再改。
                target.delete();
                staging.renameTo(target);
            }
            jlog("输入法结果 seq=" + seq + " commit=" + commit + " text=" + text);
        } catch (Throwable ignored) {
        }
    }

    /** 字幕/歌词同步用不到，但保留接口，避免 native 侧调用失败。 */
    public static void setTextInput(final String text) {
        final EditText field = imeField;
        if (field == null) {
            imeText = text == null ? "" : text;
            return;
        }
        field.post(
                new Runnable() {
                    @Override
                    public void run() {
                        field.setText(text == null ? "" : text);
                        field.setSelection(field.getText().length());
                    }
                });
    }

    public static void stopTextInput() {
        final MainActivity activity = instance;
        imeText = "";
        imeFinished = false;
        imeCommit = false;
        imeActive = false;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        dismissIme();
                    }
                });
    }

    private static void dismissIme() {
        android.app.AlertDialog dialog = imeDialog;
        imeDialog = null;
        if (dialog != null) {
            try {
                dialog.setOnCancelListener(null);
                dialog.dismiss();
            } catch (Throwable ignored) {
            }
        }
        imeField = null;
    }

    private static InputMethodManager inputMethod() {
        return (InputMethodManager)
                instance.getSystemService(Context.INPUT_METHOD_SERVICE);
    }

    private static MainActivity instance;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        instance = this;
        super.onCreate(savedInstanceState);
        jlog("MainActivity onCreate");
        startImeWatcher();
    }

    /** 给输入页用的日志入口。 */
    static void jlogPublic(String message) {
        jlog(message);
    }

    /** 往 native 那份 startup.log 里追加一行，方便两端对照时间线。 */
    private static void jlog(String message) {
        try {
            MainActivity activity = instance;
            if (activity == null) {
                return;
            }
            java.io.File directory = activity.getExternalFilesDir(null);
            if (directory == null) {
                directory = activity.getFilesDir();
            }
            if (directory == null) {
                return;
            }
            if (!directory.exists()) {
                directory.mkdirs();
            }
            java.io.FileWriter writer =
                    new java.io.FileWriter(new java.io.File(directory, "startup.log"), true);
            writer.write("[" + System.currentTimeMillis() + "] [java] " + message + "\n");
            writer.close();
        } catch (Throwable ignored) {
        }
    }

    @Override
    protected void onDestroy() {
        if (instance == this) {
            instance = null;
        }
        super.onDestroy();
    }

    /** Android 11+ 的「所有文件访问」是否已授权。 */
    public static boolean hasAllFilesAccess() {
        try {
            if (Build.VERSION.SDK_INT >= 30) {
                return android.os.Environment.isExternalStorageManager();
            }
        } catch (Throwable ignored) {
        }
        return true;
    }

    /** 跳到系统的「所有文件访问」授权页（Android 11+ 才有）。 */
    public static void requestAllFilesAccess() {
        final MainActivity activity = instance;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            Intent intent =
                                    new Intent(
                                            android.provider.Settings
                                                    .ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION);
                            intent.setData(Uri.parse("package:" + activity.getPackageName()));
                            activity.startActivity(intent);
                            jlog("已打开所有文件访问授权页");
                        } catch (Throwable error) {
                            try {
                                activity.startActivity(
                                        new Intent(
                                                android.provider.Settings
                                                        .ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
                                jlog("已打开所有文件访问列表页");
                            } catch (Throwable failed) {
                                jlog("打开所有文件访问授权页失败：" + failed);
                            }
                        }
                    }
                });
    }

    public static void requestStoragePermission() {
        final MainActivity activity = instance;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        if (Build.VERSION.SDK_INT >= 23) {
                            activity.requestPermissions(
                                    new String[] {"android.permission.READ_EXTERNAL_STORAGE"},
                                    REQ_PERMISSION);
                        }
                    }
                });
    }

    public static void pickDirectory() {
        final MainActivity activity = instance;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        pickedPath = "";
                        pickError = "";
                        try {
                            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
                            intent.addFlags(
                                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                                            | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                            activity.startActivityForResult(intent, REQ_TREE);
                        } catch (Throwable error) {
                            pickError = "打不开文件管理器：" + error;
                        }
                    }
                });
    }

    public static void clearPick() {
        pickedPath = "";
        pickError = "";
    }

    /** 用系统文件管理器选一个文件（.svp/.ust/.ustx/.vsqx/.mid），复制到缓存后回传路径。 */
    public static void pickFile() {
        final MainActivity activity = instance;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(
                new Runnable() {
                    @Override
                    public void run() {
                        pickedFilePath = "";
                        pickError = "";
                        try {
                            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                            intent.addCategory(Intent.CATEGORY_OPENABLE);
                            intent.setType("*/*");
                            intent.putExtra(
                                    Intent.EXTRA_MIME_TYPES,
                                    new String[] {
                                        "application/octet-stream",
                                        "text/plain",
                                        "application/json",
                                        "application/xml",
                                        "text/xml",
                                        "audio/midi",
                                        "audio/x-midi"
                                    });
                            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                            activity.startActivityForResult(intent, REQ_FILE);
                        } catch (Throwable error) {
                            pickError = "打不开文件管理器：" + error;
                        }
                    }
                });
    }

    public static void clearPickedFile() {
        pickedFilePath = "";
    }

    private void importFile(Uri uri) {
        try {
            String name = "import.dat";
            android.database.Cursor cursor =
                    getContentResolver()
                            .query(uri, null, null, null, null);
            if (cursor != null) {
                int index = cursor.getColumnIndex(android.provider.OpenableColumns.DISPLAY_NAME);
                if (index >= 0 && cursor.moveToFirst()) {
                    String value = cursor.getString(index);
                    if (value != null && !value.isEmpty()) {
                        name = value;
                    }
                }
                cursor.close();
            }
            java.io.File directory = new java.io.File(getCacheDir(), "import");
            if (!directory.exists() && !directory.mkdirs()) {
                pickError = "无法创建缓存目录";
                return;
            }
            java.io.File target = new java.io.File(directory, name.replace('/', '_'));
            java.io.InputStream input = getContentResolver().openInputStream(uri);
            if (input == null) {
                pickError = "无法读取所选文件";
                return;
            }
            java.io.OutputStream output = new java.io.FileOutputStream(target);
            byte[] buffer = new byte[8192];
            int read;
            long total = 0;
            while ((read = input.read(buffer)) > 0) {
                total += read;
                if (total > 64L * 1024 * 1024) {
                    input.close();
                    output.close();
                    pickError = "文件超过 64 MiB";
                    return;
                }
                output.write(buffer, 0, read);
            }
            input.close();
            output.close();
            pickedFilePath = target.getAbsolutePath();
        } catch (Throwable error) {
            pickError = "读取文件失败：" + error;
        }
    }

    @Override
    public void onRequestPermissionsResult(
            int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_PERMISSION) {
            permissionResult = (grantResults.length > 0) ? grantResults[0] : -1;
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_FILE) {
            if (resultCode != RESULT_OK || data == null || data.getData() == null) {
                pickError = "已取消选择";
                return;
            }
            importFile(data.getData());
            return;
        }
        if (requestCode != REQ_TREE) {
            return;
        }
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            pickError = "已取消选择";
            return;
        }
        String path = treeUriToPath(data.getData());
        if (path == null || path.isEmpty()) {
            pickError = "这个目录不在共享存储里，换个位置试试：" + data.getData();
            return;
        }
        pickedPath = path;
    }

    /** 把 content://com.android.externalstorage.documents/tree/primary%3AMySinger 还原成路径。 */
    private static String treeUriToPath(Uri uri) {
        try {
            String documentId = DocumentsContract.getTreeDocumentId(uri);
            if (documentId == null) {
                return null;
            }
            int colon = documentId.indexOf(':');
            String volume = (colon >= 0) ? documentId.substring(0, colon) : documentId;
            String relative = (colon >= 0) ? documentId.substring(colon + 1) : "";
            java.io.File candidate;
            if ("primary".equalsIgnoreCase(volume) || "home".equalsIgnoreCase(volume)) {
                candidate =
                        relative.isEmpty()
                                ? new java.io.File("/storage/emulated/0")
                                : new java.io.File("/storage/emulated/0/" + relative);
            } else {
                candidate =
                        relative.isEmpty()
                                ? new java.io.File("/storage/" + volume)
                                : new java.io.File("/storage/" + volume + "/" + relative);
            }
            if (!candidate.exists()) {
                return null;
            }
            return candidate.getAbsolutePath();
        } catch (Throwable error) {
            return null;
        }
    }
}