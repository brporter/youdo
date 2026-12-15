# Run YouDo on shell.betaporter.dev

The `linux/amd64` image `youdo:vm` serves the React app and its Rust API on port 8080. The VM’s Caddy terminates HTTPS over the existing external `web` Docker network. YouDo uses its own PostgreSQL 17 container and persistent `youdo_pgdata` volume. Compose leaves both services’ ports private.

## Deploy from GitHub Container Registry

The **Build and publish YouDo** workflow tests the frontend and backend and
publishes the combined Linux amd64 image to `ghcr.io/brporter/youdo` on pushes to
`main`. Main pushes publish a commit SHA tag and `latest`. Manual builds publish the SHA tag by default.

CI publishes image candidates to GHCR. Copy the digest from the successful
workflow summary into `youdo.app` in [shared/images.json](https://github.com/brporter/shared/blob/main/images.json).
Merge a separate PR there to deploy. Publishing a tag leaves production unchanged.
[Shared](https://github.com/brporter/shared) owns production Compose files, routes and rollback.

Each workflow run also provides
a Docker archive for seven days. From a machine with access to the repository:

```sh
release_dir=$(mktemp -d)
gh run download -R brporter/youdo RUN_ID -n youdo-linux-amd64 -D "$release_dir"
ssh shell.betaporter.dev 'sudo -n docker image load' < "$release_dir/youdo-linux-amd64.tar.gz"
```

## Load a locally built image

The build runs from the YouDo project root. The second command streams the image into the VM’s Docker store.

```sh
docker build --platform linux/amd64 -t youdo:vm .
docker image save --platform linux/amd64 youdo:vm | ssh shell.betaporter.dev 'sudo -n docker image load'
```

If using the supplied archive, load it with:

```sh
ssh shell.betaporter.dev 'sudo -n docker image load' < artifacts/youdo-linux-amd64.tar.gz
```

## Start a new stack

Render the stack from shared. Create `/opt/youdo/.env` with mode 600. Generate a PostgreSQL password with `openssl rand -hex 32`. See the [sign-in setup and security review](AUTH.md) for provider credentials and account migration.

- `POSTGRES_PASSWORD` is used by the database and the app.
- `YOUDO_ACCESS_KEY` is optional and only used to assign the pre-account workspace to its owner during migration.

```sh
cd /opt/youdo
sudo docker compose up -d --no-deps --wait db
sudo docker compose up -d --no-deps --wait app
sudo docker compose ps
sudo docker compose logs --tail=50 app
```

The Rust service applies its embedded database migrations on startup.

## Shared Caddy

The Azure DNS apex A record is an alias to the VM’s `shell-ip` public IP resource. The shared Caddyfile owns the YouDo routes. Use HTTPS for the browser and API. The public health routes return status codes only.

```sh
sudo docker exec shared-caddy-1 caddy validate --config /etc/caddy/Caddyfile
sudo docker exec shared-caddy-1 caddy reload --config /etc/caddy/Caddyfile
curl -fsS https://getyoudo.com/ready
curl -sS -o /dev/null -w '%{http_code}\n' https://getyoudo.com/api/workspace
```

The workspace API returns 401 to anonymous requests without a browser authentication prompt. Use **Sign In** in the list toolbar. On the first visit, the sign-in dialog also offers browser-only use.

## Bring over existing browser data

Open the updated YouDo frontend at the original browser origin and choose **Data settings → Export workspace**. Open the hosted URL and select the JSON file under **Data settings → Import workspace**. Sign in first if the imported tasks should belong to a synced account. Browser storage is scoped to each origin, including its port. The import merges records with distinct IDs and leaves the existing workspace intact when a matching ID has different data.

YouDo saves edits locally first. It syncs shortly after edits and checks the server about every ten seconds while open. Independent changes merge automatically. If both devices changed the same record or their edits cannot be merged safely, the app asks which workspace version to keep. Export the device version first if you want a copy.

## Updates and backups

Use the host release lock and change only the intended service. For an app
update from `/opt/youdo`, verify the digest and revision, then set the digest in `.env`. Run
`sudo docker compose pull app` followed by
`sudo docker compose up -d --no-deps --wait app`.
Check `/ready`, session access and telemetry before continuing.

Back up the database before production updates and on a regular schedule. For example, run this on the VM from `/opt/youdo`:

```sh
sudo docker compose exec -T db pg_dump -U youdo -d youdo -Fc > youdo.dump
```

Protect both the dump and browser exports as private task data. Preserve the named PostgreSQL volume across updates.

## List sharing

Production sends invitations from `info@getyoudo.com` through SMTP2GO. Verify the sender address or domain in SMTP2GO. Give the sending key access to `/email/send` and leave click tracking off to preserve the personal invitation URL. Store `YOUDO_SMTP2GO_API_KEY` in the root-only `/opt/youdo/.env` file. From `/opt/youdo`, run `sudo docker compose up -d --no-deps --wait app` after changing credentials. [SMTP2GO setup](https://developers.smtp2go.com/docs/getting-started)

To switch to Resend, set `YOUDO_EMAIL_PROVIDER=resend`, `YOUDO_RESEND_API_KEY`, and a verified `YOUDO_SHARE_FROM` in the same file and recreate the app. Both providers send the same HTML and plain-text invitation.

Signed-in owners can open a synced custom list, choose **List options → Share list**, and enter an email address. Invitations expire after seven days. The personal link can be redeemed once by a signed-in account. Anyone who receives a forwarded, unredeemed link can claim it. Accepted lists appear under **Shared with me** with a people icon. Changes go to the owner’s list. The owner can cancel an invitation or remove access in the same dialog. Deleting a list also removes its invitations and grants.

## Application telemetry

Create the private shell-youdo network with the Shared stack before deploying.
YOUDO_OTEL_ENABLED=1 exports traces and metrics to the private collector.
YOUDO_BROWSER_TELEMETRY=1 enables browser reports. Grafana access and all
monitoring infrastructure are managed independently in Shared.
