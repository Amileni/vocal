# Phase 1 report

Measurements of task T1.10, taken on December 18, 2026. Goal of the phase: two friends talk
through the server with `vocal-cli`, and N1 and N2 are measured (`docs/spec/01-product.md`).

| Target | Result | Status |
| --- | --- | --- |
| N1: relaying a voice packet < 1 ms at the 99th percentile | 0.062 ms (10 clients, 3 speakers), 0.155 ms (100 streams) | met |
| N2: mouth-to-ear latency < 60 ms median (fiber) | to be measured | waits for manual test M-03 (owner) |

## Machine and method

- **Machine:** a cloud virtual machine, 4 vCPU (Intel Xeon, 2.1 GHz), 15 GiB of RAM, Linux
  6.18. Server and clients on the same machine, over the loopback interface.
- **Builds:** release, from commit `c791744` plus this task (T1.9, merged since, does not touch the server or the relay path).
- **Command:** `vocal-cli bench --clients 10 --speakers 3 --seconds 60 [--bulk-mib 25]`.
  Every client joins `Voice`; each speaker sends one 160-byte packet every 20 ms (about Opus
  at 64 kbit/s). The payload carries the send time, so each receiver measures the **one-way**
  time from the sender's `send_voice` to its own voice event: client, network, server and
  client again. All clients run in one process and share one clock.
- **Server relay time (N1):** logged by the server every 60 s (`voice relay time`), from the
  datagram read to the last send to the channel.
- **Transfer:** `--bulk-mib 25` sends 25 MiB to the test sink (stream `0x7F`) on the first
  speaker's connection, starting at a quarter of the run. Voice and the transfer share the same
  QUIC connection, as a file upload will in phase 3.

## Results

| Run | Voice packets expected | Lost | One-way p50 | One-way p99 | Max | Server relay p50 / p99 |
| --- | --- | --- | --- | --- | --- | --- |
| 10 clients, 3 speakers, binary | 81,000 | 0 | 0.50 ms | 0.89 ms | 5.53 ms | 25 / 62 µs |
| same, with a 25 MiB transfer | 80,982 | 0 | 0.52 ms | 1.03 ms | 5.47 ms | 26 / 80 µs |
| during the transfer only | 81 | 0 | 0.52 ms | 2.51 ms | 2.51 ms | |
| 10 clients, 3 speakers, Docker (`compose.yml`, host network) | 81,000 | 0 | 0.52 ms | 0.95 ms | 4.79 ms | 25 / 54 µs |
| 11 clients, 10 speakers (100 streams), binary | 300,000 | 0 | 0.37 ms | 0.74 ms | 7.41 ms | 22 / 155 µs |

The 25 MiB transfer took 0.06 s (395 MiB/s) over loopback.

## Reading

- **N1 is met** with a wide margin: the server relays a packet in 62 µs at the 99th percentile
  with 10 clients, and 155 µs with 100 streams. Docker with the host network costs nothing
  measurable.
- **No loss** in any run, transfer included.
- **Transfer:** over loopback, the transfer ends in 60 ms, so only 9 packets per speaker were
  sent during it. The p99 rose from about 1 ms to 2.5 ms over those packets, with no loss. This
  does **not** show what happens on a real link: loopback has no bottleneck, so QUIC congestion
  control never has to hold voice behind the transfer. That is the risk named in the phase 1
  plan, and it needs a run where the server's upload or the client's link is the bottleneck,
  for example `vocal-cli bench --bulk-mib 25` from a home connection to the real server (manual
  test P-01). Shaping the loopback with `tc netem` was not possible on this machine.
- **Proposal if P-01 shows voice degrading during a transfer** (not applied): move file
  transfers to a second, dedicated QUIC connection, so each connection has its own congestion
  window and voice datagrams never wait behind file data; or, further, carry voice on an
  encrypted UDP transport outside QUIC. The first one is a small change on the client and keeps
  one protocol.

## Still to do by the owner

- M-03 (mouth-to-ear latency, gives N2) and the other hardware tests in
  [`manual-tests.md`](manual-tests.md).
- P-01: the bench with and without `--bulk-mib 25` over a real Internet link.
- D-01: the Docker installation on the real server.
