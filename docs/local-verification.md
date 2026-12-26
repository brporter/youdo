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
Review the code before running it. A separate worktree isolates files,
but build steps still run with your Mac account’s permissions.

Push your signed branch to YouDo, then run these commands from the root
before opening the PR. Use a checkout where `origin` points to
`brporter/youdo`. Each new commit needs a fresh receipt.

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
node scripts/verify-ios.mjs
```

The script tests HEAD in a detached worktree and checks that it stayed clean
(`scripts/verify-ios.mjs:22-52`). The suite checks unsigned Debug and Release
iPhone builds for MSAL and its runtime search path
(`scripts/test-ios.sh:25-31`, `scripts/check-ios-frameworks.sh:4-15`).
It requires 100% executable line coverage before UI tests (`scripts/test-ios.sh:33-44`,
`scripts/check-ios-coverage.py:6-29`). The reporter reads both Xcode result
bundles and rejects empty or incomplete runs (`scripts/verify-ios.mjs:11-19`).

The script signs and pushes a Git tag named `youdo-ios/<commit>`. The tag
records the commit, tester, time, Xcode and iOS versions, test counts and
coverage (`scripts/verify-ios.mjs:38-48,65-75`). The tag and its message
are public. Keep private data out of your Git identity.

Use `node scripts/verify-ios.mjs --local` for a rehearsal without publishing.
Use `bash scripts/test-ios.sh` to test uncommitted changes. Contributors
without write access can run either command and ask an approved maintainer
to review and test their commit on a YouDo branch.

## Approve testers

A repository administrator maintains the `IOS_SIGNERS` Actions variable.
Add one line per trusted SSH public key. Replace the login and key below.
Preserve existing entries. Never store private keys in GitHub variables.

```text
login namespaces="git" ssh-ed25519 PUBLIC_KEY
```

Compare fingerprints with the contributor before adding a key. Remove a
key to revoke its authority for future checks. GitHub account registration
alone grants no authority to sign iOS results. A signature identifies who
attested to the results. Anyone controlling an approved key can make that
claim, so review changes to the test and verification scripts.

## Verify receipts

The Linux job fetches the exact tag, verifies the signature against the
approved keys and checks the signed target and test results
(`scripts/check-ios-receipt.sh:4-37`). Inspect **Local iOS** in the PR for
the signer and results. If the check ran before the tag arrived, rerun
failed jobs. If only the tag push failed, retry with
`git push origin "refs/tags/youdo-ios/$(git rev-parse HEAD)"`.

Require **Verify** from GitHub Actions and a pull request on main.
Verify includes **Local iOS** (`.github/workflows/verify.yml:94-117`).
Publication checks the receipt again for the merged PR head
(`.github/workflows/deploy.yml:27-44`).

Use [GitHub rulesets](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets)
to require signed commits on all branches. The PR workflow also checks
every commit (`.github/workflows/verify.yml:43-51`).
