# Commit signing and local iOS tests

## Summary

Sign each commit and report iOS results for the exact commit under review.
Require **Verify** and **Local iOS** before merging into main.

## Sign commits

Use a Git version that supports SSH signing. Add your public key to
[GitHub SSH keys](https://github.com/settings/keys) as a **Signing Key**.
Register it separately even if you already use it to authenticate. Check
that your Git email matches a verified address on your GitHub account.

From the checkout, substitute your public key path and run these commands
once per clone.

```sh
git config --local gpg.format ssh
git config --local user.signingkey "$HOME/.ssh/id_ed25519.pub"
git config --local commit.gpgsign true
git config user.email
```

Commit normally. Your SSH agent or private key signs the commit contents,
including its parent history. GitHub verifies the signature against your
account. Check for **Verified** after pushing. A sign-off line adds text
only. Rewriting commits changes their IDs and requires fresh signatures
and test results. See [GitHub signature verification](https://docs.github.com/en/authentication/managing-commit-signature-verification/about-commit-signature-verification).

## Run tests

Use a trusted Mac with Xcode, an iPhone simulator, Node, Python 3 and Git.
Review changes to scripts, dependencies and build steps before running them.
A separate worktree isolates files, but code still runs with your Mac account’s
permissions. Never run untrusted pull requests on the reporting Mac.

Push the signed branch first. Check out the commit to verify. Set
`IOS_CHECK_APP_ID` to the numeric ID of the reporting App. Run from the
repository root.

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
node scripts/verify-ios.mjs
```

The script creates a detached worktree at HEAD, runs the tests and checks
that the files and commit stayed unchanged (`scripts/verify-ios.mjs:22-49`).
The suite requires 100% executable app line coverage before it starts UI
tests (`scripts/test-ios.sh:23-35`, `scripts/check-ios-coverage.py:6-29`).
The reporter checks both Xcode result bundles and posts the outcome to
the same commit (`scripts/verify-ios.mjs:11-19,52-69`).

Run `node scripts/verify-ios.mjs --local` for a rehearsal without GitHub.
Use `bash scripts/test-ios.sh` to test uncommitted edits. Neither command
posts a check. Repeat the reporting command after each push or interrupted
run. Editing a PR description keeps the same commit.

## Reporting App

1. Register a private [GitHub App](https://github.com/settings/apps/new).
   Disable webhooks. Grant only repository **Checks** read and write access
   plus GitHub’s mandatory metadata access. Install it only on `brporter/youdo`.
2. Generate an App private key. Keep it separate from the personal signing
   key. Install it outside the repository at
   `~/.config/youdo-local/ios-check.pem` with mode `0600`. Keep the parent
   directory private. Protect the key like a credential that can approve
   tests. The reporter requests a short-lived token limited to YouDo
   (`scripts/ios-check.mjs:26-53`).
3. Set the repository Actions variable `IOS_CHECK_APP_ID` and the Mac’s
   environment variable to the same numeric App ID. Run the reporting
   command on a trusted commit to register **Local iOS** with GitHub.
4. In the main branch ruleset, require a pull request, **Verify** from
   GitHub Actions and **Local iOS** from this App. Select the specific
   sources. GitHub applies both checks independently. Verify checks the
   App rule (`.github/workflows/verify.yml:94-118`). Publication checks
   both results on the merged PR head (`.github/workflows/deploy.yml:24-48`).
5. Confirm GitHub verifies each contributor’s signing key and resolve
   pending unsigned branches before activating **Require signed commits**
   on all branches. The PR workflow checks every commit too
   (`.github/workflows/verify.yml:43-51`). See [GitHub rulesets](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets).

## Trust limits

A commit signature identifies the signing key. The App reports what its
operator ran. Anyone who controls that App key can report a result. Keep
the key off shared machines and revoke it in GitHub if exposed.
