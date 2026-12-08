// graphene hierarchy server: a long-lived UiAutomation connection that dumps the screen's accessibility
// hierarchy in the same XML format as `uiautomator dump --compressed`, once per line read from stdin.
//
// `uiautomator dump` starts a new process and waits for the UI to be idle for a second on every call (~2.5 s);
// this answers in tens of milliseconds. graphene waits for the screen to settle itself.
//
// Built by build.sh into graphene-hierarchy.jar (checked in, so graphene builds without Java or the Android SDK).
// Run: CLASSPATH=/system/framework/uiautomator.jar:/data/local/tmp/graphene-hierarchy.jar \
//      app_process /system/bin dev.graphene.HierarchyServer
// Protocol: each input line asks for one dump; each answer is one line, the XML, or "ERR <message>".
package dev.graphene;

import android.app.UiAutomation;
import android.graphics.Point;
import android.graphics.Rect;
import android.util.Xml;
import android.view.Display;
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
        while (in.readLine() != null) {
            String answer;
            try {
                answer = dump(automation);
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
