# Trying graphene on your own app

For developers who want to use graphene on a real app for a few weeks and tell us where it is wrong. graphene is free, runs on your own computer and sends nothing anywhere, so nobody hears of a wrong result unless you report it.

You need an app you work on (web, Android or iOS) and about an hour in the first week, then a few minutes a week.

## The first week

1. Install graphene and run `graphene init` in the app's project folder ([README](../README.md)). If you get stuck here for more than ten minutes, stop and [report it](https://github.com/jackson-kanchanapally/graphene/issues/new/choose): that counts as a bug.
2. Write tests for three things your users do every day, with `graphene new` or in plain English. Take one that is dull, such as signing in, and one that involves an amount, a date or a list.
3. Run them with `graphene run all`.
4. **Break the app on purpose.** Change a total, hide a button, make the server answer with an error. Each time a test has to fail, and for the right reason. A test that still passes is the most useful thing you can find.

## After that

Run `graphene run all` whenever you would test by hand: before a merge, before a release. When a result surprises you, look at the app yourself and decide who was right.

| You see | It is |
|---|---|
| The test passed, and the app was broken | a **false pass**: please always report it |
| The test failed, and the app was fine | a **false alarm** |
| The issue is real, and blamed on the wrong side | a **wrong blame** |
| It passes and fails by turns, with nothing changed | a **flaky** result |

Keep a count, even a rough one: how many runs there were, how many issues were real and how many were not. "40 runs, 6 real issues, 2 false alarms" says more than any opinion.

## Reporting

Open a [Wrong result](https://github.com/jackson-kanchanapally/graphene/issues/new?template=wrong_result.yml) issue. It asks for the step, what was on the screen and what graphene said.

- **Leave out what is private**: names, addresses, data and screenshots of your app. A made-up page that goes wrong in the same way is better than the real one.
- For a web page, a few lines of HTML are enough. They go into the [list of right and wrong steps](../tests/truth/steps.txt) that every version of graphene has to get right, so the same mistake does not come back.

## After a month

Three answers help most: would you miss graphene if it were gone, what made you distrust it, and what did you still test by hand? Put them in an issue, with your count.
