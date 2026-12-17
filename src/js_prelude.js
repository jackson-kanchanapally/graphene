// What Maestro's JavaScript offers besides the language itself.
var output = {};
var json = (text) => JSON.parse(text);
var console = {};
for (const level of ["log", "info", "warn", "error", "debug"]) {
  console[level] = (...parts) => {
    __log(parts.map((p) => (typeof p === "object" && p !== null ? JSON.stringify(p) : String(p))).join(" "));
  };
}

var http = {
  request(url, options) {
    const o = options || {};
    const text = (v) => (typeof v === "string" ? v : JSON.stringify(v));
    const ask = { headers: {}, form: null, body: null };
    for (const k in o.headers || {}) ask.headers[k] = String(o.headers[k]);
    if (o.multipartForm) {
      ask.form = Object.entries(o.multipartForm).map(([name, v]) =>
        v && v.filePath ? { name, file: String(v.filePath), type: v.mediaType } : { name, value: text(v) }
      );
    } else if (o.body !== undefined && o.body !== null) {
      ask.body = text(o.body);
    }
    return JSON.parse(__http(String(o.method || "GET").toUpperCase(), String(url), JSON.stringify(ask)));
  },
};
for (const method of ["get", "post", "put", "delete"]) {
  http[method] = (url, options) => http.request(url, { ...options, method });
}

var faker = (() => {
  const int = (a, b) => a + Math.floor(Math.random() * (b - a + 1));
  const pick = (list) => list[int(0, list.length - 1)];
  const digits = (n) => Array.from({ length: n }, () => int(0, 9)).join("");
  const letters = (n) => Array.from({ length: n }, () => String.fromCharCode(int(97, 122))).join("");
  const first = () => pick(["Asha", "Ben", "Chen", "Dana", "Elif", "Femi", "Grace", "Hugo", "Ines", "Jonas"]);
  const last = () => pick(["Rao", "Smith", "Li", "Costa", "Kaya", "Okafor", "Novak", "Silva", "Berg", "Tanaka"]);
  const words = ["lorem", "ipsum", "dolor", "sit", "amet", "sed", "tempor", "magna", "quis", "nulla", "velit", "elit"];
  const some = (n) => Array.from({ length: n }, () => pick(words)).join(" ");
  const sentence = () => { const s = some(int(5, 9)); return s[0].toUpperCase() + s.slice(1) + "."; };
  const city = () => pick(["Pune", "Lagos", "Lima", "Oslo", "Perth", "Osaka", "Porto", "Quito"]);
  const street = () => int(1, 200) + " " + pick(["Oak", "River", "Station", "Garden", "Hill"]) + " Street";
  const mail = () => (first() + "." + last() + digits(4)).toLowerCase() + "@example.com";
  const day = (from, to) => new Date(Date.now() + int(from, to) * 86400000).toISOString().slice(0, 10);
  const data = {
    name: {
      firstName: first, lastName: last, fullName: () => first() + " " + last(), name: () => first() + " " + last(),
      username: () => (first() + "." + last()).toLowerCase(), prefix: () => pick(["Mr.", "Ms.", "Dr."]),
    },
    internet: {
      emailAddress: mail, safeEmailAddress: mail, username: () => first().toLowerCase() + digits(3),
      password: (min = 8, max = 16) => letters(int(+min, +max) - 2) + int(10, 99), url: () => "https://example.com/" + letters(6),
      domainName: () => "example.com", uuid: () => [8, 4, 4, 4, 12].map((n) => Array.from({ length: n }, () => int(0, 15).toString(16)).join("")).join("-"),
      ipV4Address: () => [10, int(0, 255), int(0, 255), int(1, 254)].join("."),
    },
    address: {
      city, cityName: city, country: () => pick(["India", "Nigeria", "Peru", "Norway", "Australia", "Japan"]),
      countryCode: () => pick(["IN", "NG", "PE", "NO", "AU", "JP"]), streetAddress: street, streetName: () => street().replace(/^\d+ /, ""),
      fullAddress: () => street() + ", " + city() + " " + digits(5), zipCode: () => digits(5), postcode: () => digits(5),
      state: () => pick(["Kerala", "Texas", "Bavaria", "Victoria"]), latitude: () => (Math.random() * 180 - 90).toFixed(6),
      longitude: () => (Math.random() * 360 - 180).toFixed(6), buildingNumber: () => String(int(1, 200)),
    },
    number: {
      digits: (n = 1) => digits(+n), digit: () => digits(1), randomDigit: () => int(0, 9), randomDigitNotZero: () => int(1, 9),
      // (As in Java: without the upper end.)
      numberBetween: (a, b) => int(+a, Math.max(+a, +b - 1)), positive: () => int(1, 1e9), negative: () => -int(1, 1e9),
      randomNumber: () => int(0, 1e9), randomDouble: (places = 2, a = 0, b = 1000) => +(+a + Math.random() * (b - a)).toFixed(+places),
    },
    phoneNumber: { phoneNumber: () => "555" + digits(7), cellPhone: () => "555" + digits(7) },
    // (Numbers that payment providers publish for tests.)
    finance: { creditCard: () => pick(["4242-4242-4242-4242", "5555-5555-5555-4444"]), iban: () => "GB33BUKB20201555555555" },
    business: { creditCardNumber: () => "4242-4242-4242-4242", creditCardExpiry: () => day(200, 900) },
    company: { name: () => last() + " " + pick(["Ltd", "Group", "& Sons"]), industry: () => pick(["Retail", "Energy", "Travel"]) },
    lorem: {
      word: () => pick(words), words: (n = 3) => some(+n), sentence, characters: (n = 20) => letters(+n),
      paragraph: () => [sentence(), sentence(), sentence()].join(" "),
    },
    color: { name: () => pick(["red", "green", "blue", "yellow", "purple", "orange"]), hex: () => "#" + int(0, 0xffffff).toString(16).padStart(6, "0") },
    commerce: { productName: () => pick(["Steel", "Cotton", "Wooden"]) + " " + pick(["Chair", "Lamp", "Shirt"]), price: () => int(1, 999) + "." + digits(2) },
    bool: { bool: () => Math.random() < 0.5 },
    date: { birthday: () => day(-25000, -7000), future: () => day(1, 365), past: () => day(-365, -1) },
    job: { title: () => pick(["Engineer", "Nurse", "Teacher", "Designer"]) },
  };
  const plain = (s) => s.toLowerCase().replace(/_/g, "");
  const find = (obj, name) => obj[name] || obj[Object.keys(obj).find((k) => plain(k) === plain(name))];
  const call = (group, what, args) => {
    const f = find(find(data, group) || {}, what);
    if (!f) throw new Error("faker." + group + "()." + what + "() is not one of the kinds of data graphene makes up");
    return f(...args);
  };
  const expression = (text) =>
    String(text).replace(/#\{([\w]+)\.([\w]+)((?:\s*,?\s*'[^']*')*)\s*\}/g, (_, group, what, args) =>
      call(group, what, [...args.matchAll(/'([^']*)'/g)].map((m) => m[1]))
    );
  return new Proxy({}, {
    get: (_, group) => {
      if (typeof group !== "string") return undefined;
      if (group === "expression") return expression;
      return () => new Proxy({}, { get: (_, what) => (...args) => call(group, what, args) });
    },
  });
})();
