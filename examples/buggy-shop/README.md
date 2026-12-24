# Buggy shop: a practice project for mynte

This tiny Python project has bugs on purpose, so you can watch mynte find and fix them.

- `total()` skips the first price
- `discount()` treats 10 as 1000%
- `average()` crashes on an empty list
- `shop.py` imports `pyfiglet`, which is not installed

Try it (you need Python):

```bash
cd examples/buggy-shop
mynte
```

Then type `/fix`. It runs the tests, fixes the bugs, installs the missing package and proves the tests pass.
Type `/undo` afterwards to see the changes put back.
