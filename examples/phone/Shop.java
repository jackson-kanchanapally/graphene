// The corner shop for Android: one file and no libraries, so that `build.sh android` needs no Gradle.
// `launch: { arguments: { bug: "total" } }` plants a bug, to see what graphene says about it.
package com.example.cornershop;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.SharedPreferences;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.Switch;
import android.widget.TextView;

public class Shop extends Activity {
    static final String[] NAMES = {
        "Desk lamp", "Wool blanket", "Coffee mug", "Plant pot", "Wall clock", "Bath towel",
        "Tea kettle", "Floor rug", "Photo frame", "Bread knife", "Soap dish", "Door mat",
    };
    static final int[] PRICES = {40, 89, 12, 18, 35, 15, 49, 120, 22, 28, 9, 31};

    final int[] cart = new int[NAMES.length];
    String bug = "";
    LinearLayout root;
    Button cartTab;
    Runnable back;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        String asked = getIntent().getStringExtra("bug");
        bug = asked == null ? "" : asked;
        root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setFitsSystemWindows(true);
        setContentView(root);
        products();
    }

    void products() {
        page("Products", null);
        ListView list = new ListView(this);
        list.setAdapter(new BaseAdapter() {
            public int getCount() { return NAMES.length; }
            public Object getItem(int i) { return NAMES[i]; }
            public long getItemId(int i) { return i; }
            public View getView(int i, View old, ViewGroup parent) {
                LinearLayout row = new LinearLayout(Shop.this);
                row.setMinimumHeight(dp(72));
                row.setDescendantFocusability(ViewGroup.FOCUS_BLOCK_DESCENDANTS);
                text(row, NAMES[i]).setLayoutParams(new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
                text(row, "$" + PRICES[i]);
                button(row, "Add", () -> add(i));
                return row;
            }
        });
        list.setOnItemClickListener((parent, view, i, id) -> detail(i));
        root.addView(list);
    }

    void detail(int i) {
        page(NAMES[i], this::products);
        text(root, bug.equals("null") ? "null" : "A good " + NAMES[i].toLowerCase());
        button(root, "Buy now", () -> {
            if (bug.equals("crash")) throw new IllegalStateException("no price for " + NAMES[i]);
            if (bug.equals("dead")) return;
            new AlertDialog.Builder(this)
                .setTitle("Add to the cart?")
                .setPositiveButton("Yes", (dialog, which) -> add(i))
                .setNegativeButton("No", null)
                .show();
        });
    }

    void cart() {
        page("Your cart", this::products);
        int sum = 0;
        for (int i = 0; i < cart.length; i++) {
            if (cart[i] == 0) continue;
            text(root, cart[i] + " × " + NAMES[i]);
            sum += PRICES[i] * (bug.equals("total") ? 1 : cart[i]);
        }
        int total = sum;
        text(root, "Total $" + total);
        EditText name = field("Your name", InputType.TYPE_CLASS_TEXT);
        field("Password", InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        Button order = button(root, "Place order", () -> text(root, "Thank you, " + name.getText()));
        order.setEnabled(false);
        name.addTextChangedListener(new TextWatcher() {
            public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
            public void onTextChanged(CharSequence s, int a, int b, int c) {}
            public void afterTextChanged(Editable s) { order.setEnabled(s.length() > 0 && total > 0); }
        });
    }

    void settings() {
        page("Settings", this::products);
        SharedPreferences kept = getPreferences(MODE_PRIVATE);
        Switch offers = new Switch(this);
        offers.setText("Email me offers");
        offers.setMinHeight(dp(48));
        offers.setPadding(dp(16), 0, dp(16), 0);
        offers.setChecked(kept.getBoolean("offers", false));
        root.addView(offers);
        TextView said = text(root, offers.isChecked() ? "Offers are on" : "Offers are off");
        offers.setOnCheckedChangeListener((view, on) -> {
            kept.edit().putBoolean("offers", on).apply();
            said.setText(on ? "Offers are on" : "Offers are off");
        });
    }

    /** An empty page with its title and the tabs, and where Back goes from it. */
    void page(String title, Runnable from) {
        back = from;
        root.removeAllViews();
        text(root, title).setTextSize(24);
        LinearLayout tabs = new LinearLayout(this);
        root.addView(tabs);
        button(tabs, "Shop", this::products);
        cartTab = button(tabs, "", this::cart);
        button(tabs, "Settings", this::settings);
        count();
    }

    void add(int i) {
        cart[i]++;
        count();
    }

    void count() {
        int n = 0;
        for (int c : cart) n += c;
        cartTab.setText("Cart (" + n + ")");
    }

    TextView text(LinearLayout in, String what) {
        TextView v = new TextView(this);
        v.setText(what);
        v.setTextSize(18);
        v.setPadding(dp(16), dp(12), dp(16), dp(12));
        in.addView(v);
        return v;
    }

    Button button(LinearLayout in, String name, Runnable then) {
        Button b = new Button(this);
        b.setText(name);
        b.setAllCaps(false);
        b.setMinHeight(dp(48));
        b.setOnClickListener(v -> then.run());
        in.addView(b);
        return b;
    }

    EditText field(String hint, int kind) {
        EditText e = new EditText(this);
        e.setHint(hint);
        e.setInputType(kind);
        e.setMinHeight(dp(48));
        root.addView(e);
        return e;
    }

    int dp(int n) { return Math.round(n * getResources().getDisplayMetrics().density); }

    @Override
    public void onBackPressed() {
        if (back == null) super.onBackPressed();
        else back.run();
    }
}
