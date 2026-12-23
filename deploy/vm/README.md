# VM deployment

## Summary

Run the React site and Rust API from one Linux AMD64 image with PostgreSQL 17.
Supply a Compose project and an HTTPS proxy. Publishing an image leaves
running installations unchanged.

## Release image

After a verified pull request merges into main, **Publish** checks the
merge and signed iOS receipt before building the image
(`.github/workflows/deploy.yml:1-52`, `.github/workflows/image.yml:15-22`).
Use `ghcr.io/brporter/youdo@sha256:…` with the digest from the workflow
summary. CI tags the merge commit and updates `latest` only if main still
points to it (`.github/workflows/image.yml:40-64`).

For an offline host, download the archive within seven days, transfer it
and load it as `youdo:release`. Replace `RUN_ID` with the publication run.

```sh
release_dir=$(mktemp -d)
gh run download -R brporter/youdo RUN_ID -n youdo-linux-amd64 -D "$release_dir"
docker image load -i "$release_dir/youdo-linux-amd64.tar.gz"
```

See [container checks](../../TESTING.md#container-checks) for local builds.

## Host setup

The repository includes an Apple override only. Supply your own
`/opt/youdo/compose.yaml`. The commands below assume these settings.

- Run `db` from `postgres:17` with `POSTGRES_USER=youdo`,
  `POSTGRES_DB=youdo` and a persistent volume at `/var/lib/postgresql/data`.
  Set `POSTGRES_PASSWORD` in a root-only `/opt/youdo/.env` with mode
  `0600`. Generate it with `openssl rand -hex 32`. Use a database health
  check such as `pg_isready -U youdo -d youdo`.
- Run `app` from the chosen image. Set its Compose environment entry to
  `DATABASE_URL: postgres://youdo:${POSTGRES_PASSWORD}@db:5432/youdo`.
  Pass `YOUDO_BASE_URL=https://getyoudo.com` or your HTTPS origin without
  a trailing slash. Explicitly pass the optional app settings you use
  from [.env.example](.env.example) (`deploy/vm/.env.example:1-32`). The server checks existing data and
  applies migrations before serving (`backend/src/main.rs:164-207`).
- Keep PostgreSQL private. Connect the proxy to `app:8080` and preserve
  [live updates](ITEM-SYNC.md#live-updates). The image runs as
  `10001:10001` (`Dockerfile:35-44`).
- Configure [sign-in](AUTH.md), invitation mail and [telemetry](../../docs/telemetry.md)
  as needed. For Apple key signing, include `-f compose.yaml -f compose.apple.yaml`
  after `docker compose` on every command.

## Backups and updates

Before upgrading, [check compatibility](ITEM-SYNC.md), block traffic and
stop all app replicas. Take a fresh backup. Keep regular backups outside
the VM and test restores in isolation. Protect dumps like private task data.

```sh
cd /opt/youdo
sudo docker compose stop app
sudo sh -c 'umask 077 && docker compose exec -T db pg_dump -U youdo -d youdo -Fc > "youdo-$(date +%Y%m%d-%H%M%S).dump"'
```

Check the dump before proceeding. Preserve the database volume. Select the
new image in Compose and pull it if you use the registry.

## Startup

```sh
cd /opt/youdo
sudo docker compose up -d --no-deps --wait db
sudo docker compose up -d --no-deps --wait app
sudo docker compose ps
sudo docker compose logs --tail=50 app
curl -fsS https://getyoudo.com/ready
curl -fsS https://getyoudo.com/api/session
curl -sS -o /dev/null -w '%{http_code}\n' https://getyoudo.com/api/v2/snapshot
```

Expect readiness to succeed, the session to list your providers and the
anonymous snapshot to return `401`. Readiness checks the database
(`backend/src/main.rs:69-84`). Verify sign-in, sync and telemetry before
reopening traffic.

## Invitation mail

Set `YOUDO_SHARE_FROM` to a verified sender. Choose one provider and pass
its key to the app (`backend/src/sharing.rs:31-45`, `backend/src/sharing/mail.rs:55-81`).

| YOUDO_EMAIL_PROVIDER | Key |
| --- | --- |
| `resend` (default) | `YOUDO_RESEND_API_KEY` |
| `smtp2go` | `YOUDO_SMTP2GO_API_KEY` |

Recreate the app after changing settings. Test **Share list** on a synced
custom list from the website. Accept the email link in a second account.
Check **Shared with me**, edit a task and verify the owner sees the change.
Remove access and retry. Avoid forwarding links. Any other signed-in
account can claim an unused link within seven days
(`backend/src/sharing.rs:131-138,187-211`).

## Browser transfer

At the original site and port, choose **Data settings → Export workspace →
Download backup**. Open the destination, sign in if you want sync, then
choose **Import workspace**. Review the counts and choose **Import tasks**
(`src/DataDialog.jsx:111-125`). Keep the file private. Check for conflicts
before clearing the original browser data.
