= Overview

Sample Sync copies files between two storage locations and keeps them in step. It runs as
a single service, reads one configuration file, and reports its progress on a health
endpoint. This guide covers installation, configuration and day-to-day operation.

#note[This guide describes version 2.4. Earlier versions used a different configuration
format; see @upgrading before reusing an old file.]

== Requirements

#table(
  columns: (1fr, 2fr),
  table.header([Component], [Requirement]),
  [Operating system], [Any 64-bit Linux with systemd],
  [Memory], [512 MB, plus 64 MB per active job],
  [Network], [Outbound HTTPS to both storage endpoints],
)

= Installation

Download the release archive, unpack it and install the binary on the path:

```sh
tar -xzf sample-sync-2.4-linux-amd64.tar.gz
sudo install -m 0755 sample-sync /usr/local/bin/
sample-sync --version
```

#tip[Run `sample-sync check` after installing. It validates the configuration and both
endpoints without copying anything.]

= Configuration

The service reads `/etc/sample-sync/config.toml`. A minimal file names the two locations
and how often to compare them:

```toml
[source]
url = "https://store-a.example.com/archive"

[target]
url = "https://store-b.example.com/archive"

[schedule]
interval = "15m"
```

== Upgrading <upgrading>

Version 2.4 renames `period` to `interval` and moves it under `[schedule]`. The service
refuses to start with the old key, so an outdated file is never read silently.

#warning[Stop the service before editing the configuration. A running job keeps the
settings it started with until it finishes.]

= Operation

The health endpoint answers on port `8080`. A healthy service returns status `200` and a
short JSON summary of the last run. Logs go to the journal and can be followed with
`journalctl -u sample-sync -f`.
