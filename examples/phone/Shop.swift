// The corner shop for iPhone: one file, so that `build.sh ios` needs no Xcode project.
// `launch: { arguments: { bug: "total" } }` plants a bug, to see what graphene says about it.
import SwiftUI

struct Product: Identifiable {
    let id: Int
    let name: String
    let price: Int
}

let products = [
    ("Desk lamp", 40), ("Wool blanket", 89), ("Coffee mug", 12), ("Plant pot", 18), ("Wall clock", 35), ("Bath towel", 15),
    ("Tea kettle", 49), ("Floor rug", 120), ("Photo frame", 22), ("Bread knife", 28), ("Soap dish", 9), ("Door mat", 31),
].enumerated().map { Product(id: $0.offset, name: $0.element.0, price: $0.element.1) }

let bug = UserDefaults.standard.string(forKey: "bug") ?? ""

@main struct Shop: App {
    @State var cart: [Int: Int] = [:]

    var body: some Scene {
        WindowGroup {
            TabView {
                ProductList(cart: $cart).tabItem { Label("Shop", systemImage: "storefront") }
                Cart(cart: cart).tabItem { Label("Cart (\(cart.values.reduce(0, +)))", systemImage: "bag") }
                Settings().tabItem { Label("Settings", systemImage: "gear") }
            }
        }
    }
}

struct ProductList: View {
    @Binding var cart: [Int: Int]

    var body: some View {
        NavigationStack {
            List(products) { p in
                HStack {
                    NavigationLink(p.name) { Detail(product: p) { add(p) } }
                    Text("$\(p.price)")
                    Button("Add") { add(p) }.buttonStyle(.borderless).frame(minWidth: 44, minHeight: 44)
                }
            }
            .navigationTitle("Products")
        }
    }

    func add(_ p: Product) { cart[p.id, default: 0] += 1 }
}

struct Detail: View {
    let product: Product
    let add: () -> Void
    @State var asked = false

    var body: some View {
        VStack(spacing: 20) {
            Text(bug == "null" ? "null" : "A good \(product.name.lowercased())")
            Button("Buy now") {
                if bug == "crash" { fatalError("no price for \(product.name)") }
                if bug != "dead" { asked = true }
            }
            .frame(minHeight: 44)
        }
        .navigationTitle(product.name)
        .alert("Add to the cart?", isPresented: $asked) {
            Button("Yes") { add() }
            Button("No", role: .cancel) {}
        }
    }
}

struct Cart: View {
    let cart: [Int: Int]
    @State var name = ""
    @State var password = ""
    @State var ordered = false

    var chosen: [Product] { products.filter { cart[$0.id] != nil } }
    var total: Int { chosen.reduce(0) { $0 + $1.price * (bug == "total" ? 1 : cart[$1.id] ?? 0) } }

    var body: some View {
        NavigationStack {
            Form {
                ForEach(chosen) { Text("\(cart[$0.id] ?? 0) × \($0.name)") }
                Text("Total $\(total)")
                TextField("Your name", text: $name)
                SecureField("Password", text: $password)
                Button("Place order") { ordered = true }.disabled(name.isEmpty || total == 0)
                if ordered { Text("Thank you, \(name)") }
            }
            .navigationTitle("Your cart")
        }
    }
}

struct Settings: View {
    @AppStorage("offers") var offers = false

    var body: some View {
        NavigationStack {
            Form {
                Toggle("Email me offers", isOn: $offers)
                Text(offers ? "Offers are on" : "Offers are off")
            }
            .navigationTitle("Settings")
        }
    }
}
