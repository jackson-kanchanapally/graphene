// graphene hierarchy server: a long-lived UiAutomation connection that dumps the screen's accessibility
// hierarchy in the same XML format as `uiautomator dump --compressed`, and puts in touches and text.
//
// `uiautomator dump` starts a new process and waits for the UI to be idle for a second on every call (~2.5 s);
// this answers in tens of milliseconds. graphene waits for the screen to settle itself. `input tap` also starts a
// process each time, cannot rest the finger before lifting it (which stops a list where it is), and types ASCII only.
//
// Built by build.sh into graphene-hierarchy.jar (checked in, so graphene builds without Java or the Android SDK).
// Run: CLASSPATH=/system/framework/uiautomator.jar:/data/local/tmp/graphene-hierarchy.jar \
//      app_process /system/bin dev.graphene.HierarchyServer
// Protocol: one command per line, one line as the answer: the XML for "dump", "OK" for the others, or "ERR <message>".
//   dump | tap <x> <y> <ms> | swipe <x1> <y1> <x2> <y2> <ms> | drag <x1> <y1> <x2> <y2> | type <text, \n and \\ escaped>
package dev.graphene;

import android.app.UiAutomation;
import android.graphics.Point;
import android.graphics.Rect;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Xml;
import android.view.Display;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.PrintStream;
import java.io.StringWriter;
import org.xmlpull.v1.XmlSerializer;

@SuppressWarnings("deprecation")
public final class HierarchyServer {
    public static void main(String[] args) throws Exception {
        Class<?> wrapperClass = Class.forName("com.android.uiautomator.core.UiAutomationShellWrapper");
        Object wrapper = wrapperClass.getDeclaredConstructor().newInstance();
        wrapperClass.getMethod("connect").invoke(wrapper);
        // Same as `uiautomator dump --compressed`: leave out views that are not important for accessibility.
        wrapperClass.getMethod("setCompressedLayoutHierarchy", boolean.class).invoke(wrapper, true);
        UiAutomation automation = (UiAutomation) wrapperClass.getMethod("getUiAutomation").invoke(wrapper);

        PrintStream out = new PrintStream(new java.io.FileOutputStream(java.io.FileDescriptor.out), false, "UTF-8");
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, "UTF-8"));
        out.print("READY\n");
        out.flush();
        String line;
        while ((line = in.readLine()) != null) {
            String answer;
            try {
                answer = line.equals("dump") ? dump(automation) : act(automation, line);
            } catch (Throwable t) {
                answer = "ERR " + String.valueOf(t).replace('\n', ' ');
            }
            out.print(answer);
            out.print("\n");
            out.flush();
        }
        try {
            wrapperClass.getMethod("disconnect").invoke(wrapper);
        } catch (Throwable ignored) {
        }
    }

    private static String act(UiAutomation automation, String line) throws Exception {
        if (line.startsWith("type ")) {
            StringBuilder text = new StringBuilder();
            for (int i = 5; i < line.length(); i++) {
                char c = line.charAt(i);
                if (c == '\\' && i + 1 < line.length()) c = line.charAt(++i) == 'n' ? '\n' : line.charAt(i);
                text.append(c);
            }
            return type(automation, text.toString());
        }
        String[] w = line.trim().split(" +");
        float[] n = new float[w.length];
        for (int i = 1; i < w.length; i++) n[i] = Float.parseFloat(w[i]);
        long down = SystemClock.uptimeMillis();
        if (w[0].equals("tap") && w.length == 4) {
            touch(automation, down, MotionEvent.ACTION_DOWN, n[1], n[2]);
            Thread.sleep((long) n[3]);
            touch(automation, down, MotionEvent.ACTION_UP, n[1], n[2]);
        } else if (w[0].equals("swipe") && w.length == 6) {
            touch(automation, down, MotionEvent.ACTION_DOWN, n[1], n[2]);
            long now;
            while ((now = SystemClock.uptimeMillis()) < down + (long) n[5]) {
                float a = (now - down) / n[5];
                touch(automation, down, MotionEvent.ACTION_MOVE, n[1] + (n[3] - n[1]) * a, n[2] + (n[4] - n[2]) * a);
                Thread.sleep(8);
            }
            touch(automation, down, MotionEvent.ACTION_MOVE, n[3], n[4]);
            touch(automation, down, MotionEvent.ACTION_UP, n[3], n[4]);
        } else if (w[0].equals("drag") && w.length == 5) {
            touch(automation, down, MotionEvent.ACTION_DOWN, n[1], n[2]);
            for (int i = 1; i <= 24; i++) {
                Thread.sleep(9);
                float t = i / 24f, a = t * t * (3 - 2 * t);
                touch(automation, down, MotionEvent.ACTION_MOVE, n[1] + (n[3] - n[1]) * a, n[2] + (n[4] - n[2]) * a);
            }
            // The finger rests: lifted now, it leaves the list where it is.
            for (int i = 0; i < 8; i++) {
                Thread.sleep(16);
                touch(automation, down, MotionEvent.ACTION_MOVE, n[3], n[4] + (i % 2));
            }
            touch(automation, down, MotionEvent.ACTION_UP, n[3], n[4]);
        } else {
            return "ERR unknown command";
        }
        return "OK";
    }

    private static void touch(UiAutomation automation, long down, int action, float x, float y) {
        MotionEvent e = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 1f, 1f, 0, 1f, 1f, 0, 0);
        e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        // Waits for the app to take it in, except while the finger moves (the next position is already on its way).
        boolean done = automation.injectInputEvent(e, action != MotionEvent.ACTION_MOVE);
        e.recycle();
        if (!done && action != MotionEvent.ACTION_MOVE) throw new IllegalStateException("the touch was not accepted");
    }

    /** Add text to the field that has the focus. */
    private static String type(UiAutomation automation, String text) {
        AccessibilityNodeInfo root = automation.getRootInActiveWindow();
        AccessibilityNodeInfo field = root == null ? null : root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (field == null) return "ERR no field has the focus";
        boolean hint = android.os.Build.VERSION.SDK_INT >= 26 && field.isShowingHintText();
        String before = hint || field.getText() == null ? "" : field.getText().toString();
        Bundle args = new Bundle();
        args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, before + text);
        return field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args) ? "OK" : "ERR the field does not take text";
    }

    private static String dump(UiAutomation automation) throws Exception {
        AccessibilityNodeInfo root = null;
        // Right after connecting, or between windows, there can briefly be no active window.
        for (int i = 0; i < 20 && root == null; i++) {
            root = automation.getRootInActiveWindow();
            if (root == null) Thread.sleep(50);
        }
        if (root == null) return "ERR no active window";
        int rotation = 0;
        Point size = new Point();
        Display display = defaultDisplay();
        if (display != null) {
            rotation = display.getRotation();
            display.getRealSize(size);
        }
        StringWriter text = new StringWriter();
        XmlSerializer xml = Xml.newSerializer();
        xml.setOutput(text);
        xml.startDocument("UTF-8", true);
        xml.startTag("", "hierarchy");
        xml.attribute("", "rotation", Integer.toString(rotation));
        node(root, xml, 0, size.x, size.y);
        xml.endTag("", "hierarchy");
        xml.endDocument();
        return text.toString().replace("\n", "&#10;").replace("\r", "&#13;");
    }

    private static Display defaultDisplay() {
        try {
            Class<?> c = Class.forName("android.hardware.display.DisplayManagerGlobal");
            Object global = c.getMethod("getInstance").invoke(null);
            return (Display) c.getMethod("getRealDisplay", int.class).invoke(global, Display.DEFAULT_DISPLAY);
        } catch (Throwable t) {
            return null;
        }
    }

    private static void node(AccessibilityNodeInfo n, XmlSerializer xml, int index, int width, int height) throws Exception {
        xml.startTag("", "node");
        xml.attribute("", "index", Integer.toString(index));
        xml.attribute("", "text", str(n.getText()));
        xml.attribute("", "resource-id", str(n.getViewIdResourceName()));
        xml.attribute("", "class", str(n.getClassName()));
        xml.attribute("", "package", str(n.getPackageName()));
        xml.attribute("", "content-desc", str(n.getContentDescription()));
        if (android.os.Build.VERSION.SDK_INT >= 26) xml.attribute("", "hint", str(n.getHintText()));
        xml.attribute("", "checkable", Boolean.toString(n.isCheckable()));
        xml.attribute("", "checked", Boolean.toString(n.isChecked()));
        xml.attribute("", "clickable", Boolean.toString(n.isClickable()));
        xml.attribute("", "enabled", Boolean.toString(n.isEnabled()));
        xml.attribute("", "focusable", Boolean.toString(n.isFocusable()));
        xml.attribute("", "focused", Boolean.toString(n.isFocused()));
        xml.attribute("", "scrollable", Boolean.toString(n.isScrollable()));
        xml.attribute("", "long-clickable", Boolean.toString(n.isLongClickable()));
        xml.attribute("", "password", Boolean.toString(n.isPassword()));
        xml.attribute("", "selected", Boolean.toString(n.isSelected()));
        Rect r = new Rect();
        n.getBoundsInScreen(r);
        // Like uiautomator: bounds clipped to the display, empty when off screen.
        if (width > 0 && height > 0 && !r.intersect(0, 0, width, height)) r.setEmpty();
        xml.attribute("", "bounds", "[" + r.left + "," + r.top + "][" + r.right + "," + r.bottom + "]");
        int count = n.getChildCount();
        for (int i = 0; i < count; i++) {
            AccessibilityNodeInfo child = n.getChild(i);
            if (child == null) continue;
            if (child.isVisibleToUser()) node(child, xml, i, width, height);
        }
        xml.endTag("", "node");
    }

    /** Text without characters that XML 1.0 cannot hold. */
    private static String str(CharSequence cs) {
        if (cs == null) return "";
        StringBuilder b = new StringBuilder(cs.length());
        for (int i = 0; i < cs.length(); i++) {
            char c = cs.charAt(i);
            if (c == 0x9 || c == 0xA || c == 0xD || (c >= 0x20 && c <= 0xD7FF) || (c >= 0xE000 && c <= 0xFFFD)
                    || Character.isSurrogate(c)) {
                b.append(c);
            }
        }
        return b.toString();
    }
}
