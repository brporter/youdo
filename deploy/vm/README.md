# Run YouDo on shell.betaporter.dev

The `linux/amd64` image `youdo:vm` serves the React app and its Rust API on port 8080. The VM’s Caddy terminates HTTPS over the existing external `web` Docker network. YouDo uses its own PostgreSQL 17 container and persistent `youdo_pgdata` volume. Compose leaves both services’ ports private.

## Deploy from GitHub Container Registry

The **Build and publish YouDo** workflow tests the frontend and backend and
publishes the combined Linux amd64 image to `ghcr.io/brporter/youdo` on pushes to
`main`. Main pushes publish a commit SHA tag and `latest`. Manual builds publish the SHA tag by default.

Production pins `YOUDO_IMAGE` to the verified registry digest for the release
and sets `YOUDO_WATCHTOWER=false` in `/opt/youdo/.env`. Keep this setting
when changing revisions. Use the image revision label to match the digest
to the telemetry bundle. Each workflow run also provides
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

Copy `deploy/vm/docker-compose.yml` and `deploy/vm/.env.example` to `/opt/youdo` on the VM. Create `/opt/youdo/.env` with mode 600. Generate a PostgreSQL password with `openssl rand -hex 32`. See the [sign-in setup and security review](AUTH.md) for provider credentials and account migration.

- `POSTGRES_PASSWORD` is used by the database and the app.
- `YOUDO_ACCESS_KEY` is optional and only used to assign the pre-account workspace to its owner during migration.

```sh
cd /opt/youdo
sudo docker compose up -d --no-deps --wait db
sudo docker compose up -d --no-deps --wait app
sudo docker compose ps
sudo docker compose logs --tail=50 app
```

The Rust service applies its embedded database migrations on startup. With a
manually loaded image, set `YOUDO_IMAGE` to the loaded tag and
`YOUDO_WATCHTOWER=false`, then run Compose with `--pull never`.

## Add the site to Caddy

The supplied Caddy stanza assumes `getyoudo.com`. The Azure DNS apex A record is an alias to the VM’s `shell-ip` public IP resource. The shared Caddyfile tracks the [YouDo stanza](Caddyfile). Use HTTPS for the browser and API. The public health routes return status codes only.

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
update from `/opt/youdo`, verify the digest, revision and matching telemetry
archive, then set the digest in `.env`. Run
`sudo docker compose --profile telemetry pull app` followed by
`sudo docker compose --profile telemetry up -d --no-deps --wait app`.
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

## Telemetry rollout

Dashboard access, browser reporting and OTLP export default to off.
The shared Caddy remains the public ingress. The telemetry profile publishes
no service ports. The YouDo cookie is checked against Postgres on every
dashboard request. Every granted admin can read both sanitized data sources.

Before release on `shell.betaporter.dev`, record the running app digest,
migration and sync mode, shared Caddy mount, Docker subnets and available
resources. Confirm that all five new private subnets are free. Back up Postgres
with a restricted `pg_dump -Fc` and verify an isolated restore. Save the live
Compose, environment and shared Caddy files in the protected backup directory.
Pin the running app digest and set `YOUDO_WATCHTOWER=false`. Verify its label
before publishing a build that applies migration 0008. Coordinate the window
and first administrator with the operator.

1. Stage the CI bundle from the verified SHA in a private directory.
   Run `shasum -a 256 -c youdo-telemetry-<SHA>.tgz.sha256`, extract, then run
   `shasum -a 256 -c SHA256SUMS` there. Compare `release.txt` against the
   intended image and check `telemetry_compose_sha256` against the staged
   `telemetry/compose.yaml`. Compare the full telemetry directory against the
   live deployment. Exclude generated metrics, keys, and persistent data from
   the comparison. The installed systemd timer and service are under
   `/etc/systemd/system`.
2. Install the Compose file and `telemetry/` in `/opt/youdo`. Preserve the
   project and database volume. Keep the prior files for rollback. Merge the
   new settings into the protected environment. For a new installation only, create a random Grafana key
   using `openssl rand -hex 32` in a root-only directory and set
   `YOUDO_GRAFANA_KEY_FILE` to its absolute path. Grant the container UID 472
   read access to the file or use a read-only bind mount with mode 0444 and
   restrict access to its host parent directory.
3. From `/opt/youdo` run `sudo docker compose --profile telemetry config --quiet`.
   For a new stack, bring up each of `collector`, `prometheus`, `tempo`, `grafana`,
   `dashboard-gate` and `container-metrics` individually. On an existing stack,
   select only the changed service. For example, run
   `sudo docker compose --profile telemetry up -d --no-deps --wait prometheus`
   for the new scrape schedule and rules. Verify each service before proceeding.
   Preserve the existing Grafana key on upgrades. Check Grafana
   privately from the gate, and check Tempo, Prometheus and Collector from the
   Prometheus container. Confirm the gate denies access while the private
   authorization listener is off. The production Collector and Grafana limits
   are 384 MiB and 1 GiB. After a targeted rollout, inspect only
   `HostConfig.Memory` for their current Compose container IDs. Expect
   `402653184` and `1073741824` bytes, respectively.
4. Set `YOUDO_IMAGE` to the verified image digest for this SHA and `YOUDO_OTEL_ENABLED=1`.
   Pull and recreate only `app` via `sudo docker compose --profile telemetry up -d --no-deps --wait app`.
   Compare the running container's `org.opencontainers.image.revision`
   label and `YOUDO_REVISION` to `release.txt`. Verify migration 0008, the
   existing sync mode, `/ready` and private signal arrival. Enable
   `YOUDO_DASHBOARD_ENABLED` and `YOUDO_BROWSER_TELEMETRY`, then recreate the
   app and recheck anonymous gate denial.
5. Change only the getyoudo.com stanza in the actual shared Caddyfile.
   Validate a candidate against the running Caddy version and environment.
   Update the mounted file in place, confirm the container sees the reviewed
   bytes, then run `sudo docker exec shared-caddy-1 caddy validate --config /etc/caddy/Caddyfile`
   and `sudo docker exec shared-caddy-1 caddy reload --config /etc/caddy/Caddyfile`.
   Restore the previous contents if validation or reload fails.
6. Check site, assets, health, readiness and the provider list. Confirm
   fresh correlation IDs on backend responses, an anonymous landing redirect,
   a normal user's denial and a designated admin's Viewer access. Find an
   actual request in Grafana. Revoke the test admin and repeat a data query.
   Record revisions, digests, migration, sync mode, signals, roles and timing
   in the restricted release record before restoring the prior app update policy.

### Container resources

Prometheus scrapes the app and container exporter every 15 seconds. It
scrapes the Collector, Tempo, and Prometheus self-metrics every 60 seconds.
Use at least four minutes for rates and increases from those three jobs.
Prometheus evaluates private warnings for a sustained series count above
6,000 and an unavailable scrape target. Operators can check `/api/v1/alerts`
from the Prometheus container over loopback, independent of Grafana.
The rules have no external notification receiver configured.

For web sync v2, count the `syncVisible*` and `syncHidden*` browser duration
series by event. Wake counts include ticks coalesced by the runner. Read
counts include the pages fetched by each scheduled cycle, and empty counts
record successful unchanged reads. The regular sync request counts remain
available. The browser records these events only with telemetry enabled.

A staging image can enable the hidden-tab backoff with
`--build-arg VITE_YOUDO_HIDDEN_SYNC_BACKOFF=1`. An unchanged read backs off
subsequent scheduled reads in a clean, hidden personal workspace for up to
60 seconds. Shared lists continue checking for revocation at the usual
cadence. Visibility, focus, reconnect, and queued changes can wake sync
immediately. Keep the build argument at its default of `0` until the
production measurements and revocation timing review are complete.

The **Container resources** row tracks CPU, charged memory and working set,
network traffic, and block-device reads and writes by Compose service. It
includes YouDo, PostgreSQL, Grafana, and the rest of the telemetry stack.
CPU is relative to one core. The sample age panel shows when collection last
worked. Network traffic is counted once when containers share a namespace.

Install the timer on the Docker host after staging the telemetry files.
The sampler reads Docker statistics on the host for the `youdo` Compose
project. The exporter container serves only the resulting metric file to
Prometheus on the private signals network.

```sh
cd /opt/youdo
sudo install -d -m 0755 telemetry/container-stats
sudo install -m 0644 telemetry/youdo-container-metrics.{service,timer} /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now youdo-container-metrics.timer
sudo systemctl start youdo-container-metrics.service
```

For an existing stack, start `container-metrics` with the telemetry profile
and reload Prometheus after updating its config. If the dashboard shows no
samples, check `systemctl status youdo-container-metrics.service` and the
`youdo-container-metrics` scrape target.

### Grant or revoke access

Verify the operator-approved account ID and provider through a trusted
channel. Open `sudo docker compose exec db psql -X -v ON_ERROR_STOP=1 -U youdo -d youdo`
in `/opt/youdo`.

```sql
\prompt 'Verified account ID: ' account_id
BEGIN;
SELECT id, provider, admin FROM accounts
WHERE id = :'account_id'::bigint FOR UPDATE;
UPDATE accounts SET admin = true
WHERE id = :'account_id'::bigint
  AND provider IN ('apple','google','microsoft')
RETURNING id, provider, admin;
```

Review exactly one expected row before `COMMIT`. Use `ROLLBACK` on any
mismatch. To revoke, set `admin = false` by ID and repeat the prior dashboard
request with the same cookie. The next request should receive 403. Record
approver, operator, environment, time, account ID and action outside telemetry.

### Measurement and recovery

**Task activity** estimates committed V2 changes over the selected period.
A reorder counts once even when it moves many records. Imports, undo of a
selection and automatic reminder delivery have separate actions. A recurring
completion includes the generated successor. Mixed edits count once under
`task_update`, with completion and list moves taking precedence.

**Operation performance** groups attempts by server action. Replayed receipts,
no-ops and failed writes are excluded from committed counts and latency.
Percentiles cover request entry through response headers. Phase times can
overlap and include database round trips. Use **Phase action** to focus on
one action. Legacy whole-workspace writes have request-level timing only.
Counts depend on successful scrapes and can be fractional or miss activity
during restarts or telemetry outages.

**Browser latency** measures time to the next animation frame after local
acceptance, initial queue delay, successful send through receipt parsing,
and time from enqueue to acknowledgment including retries. Browser reports
are best effort and include local activity. They omit search terms and IDs.

HTTP operations are completed application attempts, including failures,
polls and replays. Browser attempts reach Prometheus in batches. Timing ends
at Axum response headers. Correlation IDs are available only for responses
that make it back from Axum. Body sizes measure the application representation,
including legacy full snapshots. An exact size may describe a planned body
even if delivery fails. Custom v1 edit labels are browser estimates.

The SMTP2GO panel counts provider attempts, accepted messages, failures, and
resends. A resend reissues an expired invitation and counts toward total
attempts. Success records provider acceptance before the invitation
transaction commits. Both providers export the same counters with separate
provider labels.

Tempo keeps traces for 24 hours. Prometheus keeps up to seven days or about
1 GB. Budget 3 GiB for Tempo including transient storage. Use a dedicated
quota where available. Monitor free disk independently and stop trace ingestion
before free space falls below 5 GiB. Resume after capacity recovers. The outage
creates a telemetry gap. Record CPU, disk slope, peak RSS, exporter loss and
app p95 in a soak on the VM before enabling the profile for users. Keep
available memory above 768 MiB and p95 overhead within 10% or 5 ms, whichever
is larger.

For an authorization failure close the dashboard handle in shared Caddy and
stop the gate. For exporter load or resource problems disable browser
reporting and OTel and recreate only the app. For deployment rollback,
restore the prior reviewed configuration. Verify whether the previous binary
accepts an already applied migration 0008. Use a compatible previous build
with 0008 when needed. Preserve volumes, migration history and signup totals.
