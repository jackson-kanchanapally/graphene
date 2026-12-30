# A phone shop, tested

The same shop for iPhone (`Shop.swift`) and Android (`Shop.java`), one file each, and one set of tests for both. With graphene, and a booted simulator or a running emulator:

```sh
cd examples/phone
./build.sh ios                   # or: ./build.sh android
graphene run all --install       # installs the app, then runs every test
graphene run buy --pdf           # one test, with a PDF report
```

`build.sh` needs only Xcode, or the Android SDK and a JDK: no project files, no Gradle.

To see what graphene says about a bug, plant one of `total`, `null`, `dead` or `crash` in a test: `- launch: { clear_state: true, arguments: { bug: total } }`.
