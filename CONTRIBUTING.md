# Contributing to NaiNote

## Parse, don't validate

If not familiar with this principle, you can refer to [Parse, don't validate](https://lexi-lambda.github.io/blog/2019/11/05/parse-don-t-validate/). To put it briefly, parse raw input at the boundary where it enters the system. Reject invalid input there. For valid input, return a value whose type captures the guarantees the parser established. Pass that value downstream so callers can rely on those guarantees without repeating the checks.

## Making changes

1. **Replace, don't stack.** Delete the old code path in the same change that introduces its replacement. Never keep the old implementation as a fallback "just in case."
2. **Delete first.** Before editing, ask "What can be deleted here?" If your change only adds code, explain why.
3. **Crash, don't swallow.** Handle an error only when you can recover from it. Otherwise, let the error propagate.

## Writing tests

Exercise each module through its public interface. Assert only what callers can observe, such as return values, errors, and visible side effects. Avoid assertions about private state, helper calls, or the order of internal operations. A refactor that preserves public behavior should leave the tests passing without edits.
