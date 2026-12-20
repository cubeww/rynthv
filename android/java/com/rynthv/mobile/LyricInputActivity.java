package com.rynthv.mobile;

import android.app.Activity;
import android.os.Bundle;
import android.text.InputType;
import android.view.Gravity;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * 歌词输入兜底页：一个独立窗口的 Activity，里面只有一个输入框。
 *
 * 为什么需要它：某些系统（鸿蒙）不允许从 NativeActivity 派生出来的对话框拿到输入法
 * 焦点，弹出来就是个没键盘的空窗。独立 Activity 有自己的窗口和输入连接，系统输入法
 * 一定接管，中文/假名走系统候选词。
 *
 * 它从 files/RynthV/ime_request.txt 里读序号和初始文字，点确定/取消后把结果写进
 * files/RynthV/ime_result.txt，原生侧照旧轮询文件。
 */
public class LyricInputActivity extends Activity {
    private int seq = 0;
    private String initial = "";
    private EditText field;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        readRequest();
        buildUi();
    }

    private void readRequest() {
        try {
            java.io.File file =
                    new java.io.File(new java.io.File(getFilesDir(), "RynthV"), "ime_request.txt");
            if (!file.exists()) {
                return;
            }
            String content =
                    new String(
                            java.nio.file.Files.readAllBytes(file.toPath()),
                            java.nio.charset.Charset.forName("UTF-8"));
            int newline = content.indexOf('\n');
            String seqText = (newline < 0) ? content : content.substring(0, newline);
            initial = (newline < 0) ? "" : content.substring(newline + 1);
            seq = Integer.parseInt(seqText.trim());
        } catch (Throwable ignored) {
        }
    }

    private void buildUi() {
        int pad = (int) (getResources().getDisplayMetrics().density * 18f);
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(pad, pad, pad, pad);
        root.setBackgroundColor(0xFF373739);

        TextView title = new TextView(this);
        title.setText("编辑歌词");
        title.setTextSize(17f);
        title.setTextColor(0xFFF2F2F2);
        root.addView(title);

        field = new EditText(this);
        field.setSingleLine(true);
        field.setTextSize(22f);
        field.setText(initial);
        field.setSelection(field.getText().length());
        field.setInputType(InputType.TYPE_CLASS_TEXT);
        field.setImeOptions(EditorInfo.IME_ACTION_DONE);
        field.setTextColor(0xFFF2F2F2);
        field.setHintTextColor(0xFF9A9A9E);
        LinearLayout.LayoutParams fieldParams =
                new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT);
        fieldParams.topMargin = pad;
        root.addView(field, fieldParams);

        LinearLayout buttons = new LinearLayout(this);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        buttons.setGravity(Gravity.END);
        LinearLayout.LayoutParams buttonsParams =
                new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT);
        buttonsParams.topMargin = pad;

        Button cancel = new Button(this);
        cancel.setText("取消");
        cancel.setOnClickListener(
                new android.view.View.OnClickListener() {
                    @Override
                    public void onClick(android.view.View v) {
                        finishWith(false, "");
                    }
                });

        Button ok = new Button(this);
        ok.setText("确定");
        ok.setOnClickListener(
                new android.view.View.OnClickListener() {
                    @Override
                    public void onClick(android.view.View v) {
                        finishWith(true, field.getText().toString());
                    }
                });

        buttons.addView(cancel);
        buttons.addView(ok);
        root.addView(buttons, buttonsParams);
        setContentView(root);

        field.requestFocus();
        field.postDelayed(
                new Runnable() {
                    @Override
                    public void run() {
                        try {
                            InputMethodManager manager =
                                    (InputMethodManager)
                                            getSystemService(INPUT_METHOD_SERVICE);
                            manager.showSoftInput(field, InputMethodManager.SHOW_IMPLICIT);
                            MainActivity.jlogPublic(
                                    "LyricInputActivity 请求输入法 isActive="
                                            + manager.isActive(field));
                        } catch (Throwable error) {
                            MainActivity.jlogPublic("LyricInputActivity 请求输入法失败：" + error);
                        }
                    }
                },
                180);
    }

    private void finishWith(boolean commit, String text) {
        MainActivity.writeImeResult(seq, commit, text);
        MainActivity.jlogPublic("LyricInputActivity 结束 commit=" + commit + " text=" + text);
        finish();
    }

    @Override
    public void onBackPressed() {
        finishWith(false, "");
    }
}