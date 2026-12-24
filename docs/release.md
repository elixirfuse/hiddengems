# Releasing

Pushing a version tag releases that version to three places:

| Where | What |
|---|---|
| [GitHub](https://github.com/elixirfuse/hiddengems/releases) | `hgem` for Apple silicon, Linux and Windows (both x86-64), the app for Apple silicon, and `SHA256SUMS` |
| crates.io | `hiddengems` (the command), `hiddengems-engine` (the library) and its parts `hiddengems-core`, `hiddengems-providers` and `hiddengems-audio` |
| [Homebrew tap](https://github.com/elixirfuse/homebrew-tap) | `Formula/hiddengems.rb` (the command) and `Casks/hiddengems.rb` (the app), from [packaging/homebrew](../packaging/homebrew) |

[release.yml](../.github/workflows/release.yml) does the work. It first runs the usual CI, compiles
each crate from its package, and builds the command and the app. If any of that fails, nothing is
published. Then it publishes in the order of the table, because a version on crates.io can never be
replaced.

## Before the first release

Do this once.

1. **Make the repository public.** Homebrew cannot download from a private one.
2. **See that CI passes on `main`.** Every release runs it first.
3. **Let the workflow write to the tap.** On GitHub, create a fine-grained token for
   `elixirfuse/homebrew-tap` only, with the permission Contents: read and write. Then save it here.
   The command asks for the token:

   ```bash
   gh secret set HOMEBREW_TAP_TOKEN --repo elixirfuse/hiddengems
   ```

4. **Let the workflow create the crates.** On crates.io, confirm your email address and create a token
   with the scopes `publish-new` and `publish-update`. Save it the same way:

   ```bash
   gh secret set CARGO_REGISTRY_TOKEN --repo elixirfuse/hiddengems
   ```

After the first release, replace the crates.io token with one that lives for a single run:

1. In the settings of each of the five crates on crates.io, add a trusted publisher: owner
   `elixirfuse`, repository `hiddengems`, workflow `release.yml`, no environment.
2. Delete the secret, and the token on crates.io. The workflow uses trusted publishing when there is no
   secret. It could not do so at first, because trusted publishing cannot create a crate.

   ```bash
   gh secret delete CARGO_REGISTRY_TOKEN --repo elixirfuse/hiddengems
   ```

The tap token expires on the date you chose. After that only the Homebrew step fails.

## Rehearse

A rehearsal builds and checks everything and publishes nothing. A pull request that changes
`release.yml`, `packaging/`, `scripts/` or `src-tauri/tauri.release.conf.json` runs one by itself. Once
the workflow is on `main`, you can also start one for any branch:

```bash
gh workflow run release.yml --ref my-branch
```

The finished run has the programs and the app to download, so you can try them before you release.

## Release a version

The examples release 0.2.0. Start on an up-to-date `main` with no uncommitted changes.

1. Choose the number. While it starts with 0, raise the middle one if a program that uses the library or
   a script that uses `hgem` could break, otherwise the last one.

2. Write it everywhere it belongs, lock files included. Skip this if you release 0.1.0 first, because the
   files say that already:

   ```bash
   scripts/release-version.sh set 0.2.0
   ```

3. In [CHANGELOG.md](../CHANGELOG.md), rename `Unreleased` to `0.2.0 - ` and the date, and put a new,
   empty `Unreleased` above it. If the first two numbers changed, also change the version in the
   example at the top of [library.md](library.md).

4. Look at the changes. Only the changelog, perhaps `library.md`, and the files with the version in them
   should be there:

   ```bash
   git diff --stat
   ```

5. Commit and tag:

   ```bash
   git commit -am "Release 0.2.0"
   ```

   ```bash
   git tag v0.2.0
   ```

6. Push both. **This publishes:**

   ```bash
   git push origin main v0.2.0
   ```

7. Follow the run:

   ```bash
   gh run watch
   ```

A tag that does not match the version in the files fails at once. A tag with a hyphen, such as
`v0.2.0-rc.1`, is marked as a prerelease on GitHub and does not reach the tap. It does reach crates.io,
where `cargo install` ignores it unless asked for that version.

The text of the GitHub release is a list of the merged pull requests. Paste the changelog's section over
it if that says more.

## Upload only the crates

When you published the files on GitHub yourself, for example because GitHub had no Mac to build on, this
uploads the crates of that tag and does nothing else:

```bash
gh workflow run release.yml --ref main -f crates_tag=v0.2.0
```

## Check the result

```bash
brew update && brew install elixirfuse/tap/hiddengems && hgem --version
```

```bash
cargo install hiddengems --version 0.2.0 --root /tmp/hgem-check
```

Install the app too, and open it. The workflow checks its signature and never starts it:

```bash
brew install --cask elixirfuse/tap/hiddengems
```

The app is signed without an Apple developer account and is not notarized. macOS therefore blocks the
first start until you allow it, and may ask for permissions, such as the microphone, again after an
update:

```bash
xattr -dr com.apple.quarantine /Applications/hiddengems.app
```

## When something fails

| What failed | What to do |
|---|---|
| Anything before "GitHub release" | Nothing was published. If it was a passing problem, use "Re-run failed jobs". Otherwise fix it on `main` and move the tag, as below |
| crates.io or Homebrew, for a passing reason or a wrong token | Fix the token, then "Re-run failed jobs". Crates that are already there are skipped, and so is a tap that is up to date |
| crates.io or Homebrew, because of something in the code | Release the next version. The tag must keep pointing at what was published |

To move a tag from which **nothing** was published:

```bash
git tag -d v0.2.0
```

```bash
git push origin :refs/tags/v0.2.0
```

Then tag and push again.

## Take a version back

- **crates.io:** `cargo yank hiddengems@0.2.0`, and the same for the other crates if they are affected.
  New projects then no longer get it. It cannot be deleted or replaced.
- **Homebrew:** revert the commit `hiddengems 0.2.0` in the tap.
- **GitHub:** mark the release as a prerelease, or delete it. The tap downloads from it, so revert the
  tap first.

Then release a fixed version under the next number.
