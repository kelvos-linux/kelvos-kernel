# Contributing to KelvOS

Bug reports, fixes and documentation are welcome.

## Before you start

- For a small fix, open a pull request.
- For a new feature or a change to the design, open an issue first so that we can agree on it.
- Report security problems privately, as described in [SECURITY.md](SECURITY.md).

## Set up

Follow the [README](README.md), then check that everything works:

```bash
just check
just run
```

## Rules for changes

- Keep each pull request to one topic.
- `just check` must pass, and KelvOS must still start with `just run` and `just run 4`.
- Say in the pull request how you checked the change. The maintainers run the full test suite, which is not public, before they merge it.
- Keep comments short, and only where the code is not clear by itself.
- User input must never cause a kernel panic. Return an error instead.
- System call numbers, rights, error codes and types in `abi/` are stable. Do not change or reuse them; additions need an issue first.
- The kernel follows [Kernel Architecture](doc/ARCHITECTURE.md). Code that can run in user space does not belong in the kernel.

## Commit messages

Start with a short line that says what the change does, such as "Fix lost wake-up in notification wait". Explain the reason below it if it is not obvious.
