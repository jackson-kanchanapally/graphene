# A web shop, tested

A page with no server and no dependencies, and tests for it. With graphene and Chrome (or Edge, Brave, Chromium) installed:

```sh
cd examples/web
graphene run                       # the list of tests
graphene run all                   # all of them, in a browser without a window
graphene run all --headed          # watch it
graphene run all -d chrome-phone   # in a window the size of a phone's
graphene run checkout --pdf        # one test, with a PDF report
```

Break something in `index.html` (rename a button, change a price) and run them again.
