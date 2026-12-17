I fixed the conflict on [!76](https://gitlab.com/acmeco/hermes-native/-/merge_requests/76): GitLab now shows it as **mergeable**, at commit `25b87be` with `main` merged in. You've marked it ready, so it can merge.

- **Text conflicts:** three files had two new module declarations side by side, one from !76 and one from !72. I kept both in each.
- **Hidden break:** !72 changed `Settings::new` to take the Mac's device settings instead of `true`/`false`, and two of !76's desktop tests still passed `false`. I updated them to pass device settings, the same way !72's tests do.

All checks pass on the merged code:

| Check | Result |
|---|---|
| Core | 824 passed, 0 failed |
| Bindings | up to date |
| Desktop tests | 281 passed, 0 failed |
| macOS type-check | 16 warnings (same as before), 0 errors |
| iOS harness | 873 passed, 0 failed |
| Android | 1,110 passed, 0 failed |

The Angelos 0.2.11 (Build 41) APK is still building. I'll send it when it's signed.
