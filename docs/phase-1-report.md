# Phase 1 report

Measurements of task T1.10, taken on December 18, 2026. Goal of the phase: two friends talk
through the server with `vocal-cli`, and N1 and N2 are measured (`docs/spec/01-product.md`).

| Target | Result | Status |
| --- | --- | --- |
| N1: relaying a voice packet < 1 ms at the 99th percentile | 0.062 ms (10 clients, 3 speakers), 0.155 ms (100 streams) | met |
| Voice during a large transfer (phase 1 risk 2) | wired: no effect (p99 1.6 ms); Wi-Fi: p99 up to 170 ms, no loss | accepted by the owner (wired is the low-latency case) |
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

### Owner's run (P-01, partial), December 19, 2026

Server in Docker (`docker/compose.yml`, host network) on the owner's Linux server; `vocal-cli`
(release build) on a Linux laptop on the same home network, so all ten clients share the
laptop's link. Same command, 60 s each. A `vocal-cli join Voice` session of the owner stayed in
the channel during both runs, so each packet was relayed to one more client than counted (10
instead of 9): about 10 % more traffic, which does not change the comparison.

| Run | Voice packets expected | Lost | One-way p50 | One-way p99 | Max |
| --- | --- | --- | --- | --- | --- |
| 10 clients, 3 speakers | 81,000 | 0 | 2.94 ms | 24.63 ms | 97.42 ms |
| same, with a 25 MiB transfer | 81,000 | 0 | 3.19 ms | 118.95 ms | 267.56 ms |
| during the transfer only (3.0 s, 8.3 MiB/s) | 4,041 | 0 | 47.82 ms | 169.90 ms | 180.08 ms |

## Reading

- **N1 is met** with a wide margin: the server relays a packet in 62 µs at the 99th percentile
  with 10 clients, and 155 µs with 100 streams. Docker with the host network costs nothing
  measurable.
- **No loss** in any run, transfer included.
- **Transfer over loopback:** the transfer ends in 60 ms, so it hardly shows: no loss, p99
  from about 1 ms to 2.5 ms over the packets sent during it. Loopback has no bottleneck.
- **Transfer over a real link (P-01): voice degrades.** Nothing is lost, but while the 25 MiB
  go out (3 s at 8.3 MiB/s, about 70 Mbit/s, the laptop's link speed), the median one-way time
  rises from 3 ms to 48 ms and the p99 from 25 ms to 170 ms. That is far above the P-01
  criterion (p99 at most 20 ms above the run without transfer) and would be heard as a delay
  of a sixth of a second whenever someone uploads a file. The phase 1 risk is confirmed.
- **What the run cannot tell yet:** whether only the voice sent on the transfer's connection is
  delayed (QUIC sends the datagrams behind the file data under one congestion window), or the
  voice of every connection (the transfer fills a queue of the shared link, Wi-Fi or router
  buffer). The bench gives one figure for all speakers, and in this run all clients share the
  laptop's link.

### Second owner's run, with the split (December 19, 2026)

Same setup (laptop on Wi-Fi, server on a cable), `bench --bulk-mib 25`, no other session:

| Voice sent during the transfer (2.6 s, 9.7 MiB/s) | Expected | Lost | p50 | p99 | Max |
| --- | --- | --- | --- | --- | --- |
| all speakers | 3,465 | 0 | 25.87 ms | 84.79 ms | 105.26 ms |
| from the transfer's connection | 1,152 | 0 | 27.81 ms | 84.79 ms | 105.26 ms |
| from the other speakers (other connections, same link) | 2,313 | 0 | 24.55 ms | 80.64 ms | 98.74 ms |

The other connections are delayed as much as the transfer's own: the queue is in the shared
link (the laptop's Wi-Fi upload), not in the QUIC connection. A second QUIC connection for
files would not help here; pacing transfers below the link rate (case 3 below) is the fix to
study.

### Third owner's run, over a cable (December 19, 2026)

Same command from the owner's Windows PC on the wired network (the transfer ran at
109.8 MiB/s, a gigabit link):

| Voice | Expected | Lost | p50 | p99 | Max |
| --- | --- | --- | --- | --- | --- |
| whole run | 81,000 | 0 | 1.07 ms | 5.67 ms | 12.40 ms |
| during the transfer (0.23 s) | 315 | 0 | 1.18 ms | 1.59 ms | 1.65 ms |
| from the transfer's connection | 99 | 0 | 1.30 ms | 1.65 ms | 1.65 ms |
| from the other speakers | 216 | 0 | 1.14 ms | 1.46 ms | 1.48 ms |

Over a cable, the transfer does not delay voice at all: the delay of the Wi-Fi runs comes from
the Wi-Fi link's queue. The risk remains wherever the sender's link is the bottleneck: Wi-Fi,
and the upload of a home Internet connection, whose router buffers behave the same way. So
pacing file transfers stays the recommendation for phase 3.

### Owner's decision (December 19, 2026)

The owner accepts the result: the low-latency use case is a wired connection, where a transfer
does not affect voice, and the Wi-Fi runs are not taken as representative. No change is
planned for phase 2; the options below stay on record for phase 3, when file transfers arrive.

### Options kept for phase 3 (not applied)

1. **Measure first:** `vocal-cli bench --bulk-mib` now splits the voice sent during the
   transfer between the transfer's connection and the other speakers, which share the same
   link. Run it again, ideally once over Wi-Fi and once over a cable: the owner's laptop was on
   Wi-Fi (the server on a cable), where the radio's own queues are a likely cause.
2. **If only that connection suffers:** move file transfers to a second, dedicated QUIC
   connection (or limit the share of the congestion window that file streams may use), so
   voice datagrams never wait behind file data. A small client change that keeps one protocol.
3. **If every connection suffers:** the queue is in the link, and no transport change on the
   voice side can fix it. Pace file transfers below the link rate: a transfer rate limit on the
   client (for example 80 % of the measured rate), or a delay-based congestion controller
   (BBR, available in quinn) on the file connection, which keeps the link's queues short.

An encrypted UDP transport outside QUIC would only help in case 2, at a much higher cost than
a second connection, so it is not proposed first.

## Still to do by the owner

- M-03 (mouth-to-ear latency, gives N2) and the other hardware tests in
  [`manual-tests.md`](manual-tests.md).
- P-01: done on the home network, over Wi-Fi and over a cable; result accepted by the owner.
- D-01: install and connection done; restart and stop times still to check.
