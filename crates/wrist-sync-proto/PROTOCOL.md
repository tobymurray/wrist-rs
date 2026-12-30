# Talking to a wrist-rs watch

What an app needs beside [`wrist_sync.proto`](proto/wrist_sync.proto) to sync with the watch. The
`.proto` has every message, its fields and their limits; this page has the rest.
[`tools/wrist-sync.py`](../../tools/wrist-sync.py) is a client written from it. Both are of protocol
version 2.

The battery and the clock need none of this: the watch also serves the standard Battery and
Current Time services.

## Bluetooth

| | UUID | |
|---|---|---|
| Service | `e38a0001-0971-4718-85f6-7e2914de1c94` | in the advertisement, by which to find the watch |
| Control | `e38a0002-0971-4718-85f6-7e2914de1c94` | the app writes requests, with or without response |
| Events | `e38a0003-0971-4718-85f6-7e2914de1c94` | the watch notifies answers and events |

- **Find it by the service**, not by its name. The watch advertises only while its radio is on.
- **Pair and bond.** Writes to Control need an encrypted link from a pairing in which both sides
  confirmed the same six digits. Until then the watch refuses them, which is what makes most hosts
  start pairing. Write with response, or the refusal goes unseen. A watch that already has a bond
  pairs with another host only once pairing is opened on its Bluetooth page.
- **Subscribe to Events on every connection**, before the first request, even if the host restored
  the subscription. The watch holds its answers until it sees the subscription written.
- **Any MTU will do.** Keep each write to the MTU less 3 bytes, 20 at the default MTU, so that it is
  never split into a long write. A larger MTU makes downloads faster, as notifications fill it.
- **One client to a connection.** Programs on one computer share its connection to the watch, and
  see each other's answers. The last to say `Hello` has it.

## Frames

A message travels in one or more frames, each a five-byte header and part of the message:

| Bytes | Field | |
|---|---|---|
| 0–1 | `seq` | little-endian, one more than the sender's previous frame, wrapping after 65535 |
| 2 | `flags` | `0x01`: the message goes on in the next frame; `0x02`: this frame continues the previous one; `0x04`: a start, below; the rest 0 |
| 3–4 | `len` | little-endian, how many bytes of the message follow |

Each direction has its own numbering. A write or notification holds one or more whole frames.

A **start frame** has flag `0x04` alone and no payload. It says that the client's numbering begins
at its `seq`, whatever came before on this connection. Draw that `seq` at random, but never the one
your last start had: the watch drops that as a copy. The watch sends none: its numbering starts
anywhere and lasts as long as the connection.

A receiver:

- takes a start frame whatever its `seq`, and drops the message it was building; but drops one with
  the `seq` of the last start it took, as a copy;
- drops a frame unless its `seq` is 1 to 32767 past the last one it took, modulo 65536: Bluetooth
  stacks can deliver a write twice. Once it has taken a start frame, 1 to 256: a frame further on may
  be a late one of the program that had the connection before;
- drops a frame with any other flag set, or with `0x04` and anything more, but counts its `seq` as
  taken, so that a message it falls into is broken;
- drops a continuation whose `seq` is not the next one, and the rest of that message;
- drops an unfinished message when a new one begins;
- drops what is left of a write too short for its header or `len`.

It never answers a dropped frame. The request times out and is sent again.

## Requests

Each message to Control is a `ToWatch`, each from Events a `FromWatch`: the `Reply` to a request,
with the request's `id` in `to`, or an `Event`.

1. **Begin every connection with a start frame, then `Hello`** with the next `seq` and an `id` drawn
   at random, both in one write if they fit. Count on from both by one. Until `Hello` is answered with a
   `HelloReply`, every other request the watch can read gets `NO_HELLO`.
2. **Use only what `HelloReply` names.** `requests` and `events` list the field numbers in
   `ToWatch.request` and `Event.body` that this watch has. Don't judge by its firmware version.
3. **Leave at most four requests unanswered.** Use a new `id` for each.
4. **Give a request 10 seconds** from its last byte; the watch answers within 8, if only `BUSY`. With
   no answer, or `NO_HELLO`, begin again: a new start frame, `Hello`, and the request. Do that once in
   a connection; the next time, disconnect. Every request is safe to repeat. If it was a file's read or
   acknowledgement that had no answer, if only because the link dropped, ask for that file after all
   others in later syncs, until it has another answer.
5. **Stop if you are replaced.** Once your last `Hello` has been answered, a `HelloReply` to an `id`
   that was no `Hello` of yours means another program has taken over the connection. Before that,
   ignore it: the watch answers `Hello`s in order, and it is an earlier program's. Leave the link up
   if closing it closes it for the other program too, as on Linux.
6. **Ignore what you don't know**: fields, events, and answers to no request of yours.

`Error` says why a request was not done:

| Code | What to do |
|---|---|
| `BUSY` | Send the same again after a second. After 10 in a row, end the sync. If it was for a file, ask for that one after all others in later syncs, until it has another answer; but for an `ON_DEMAND` one, first in the next. |
| `NOT_FOUND` | The file is not where it was. Forget it: if the watch still has it, a later list gives it again. |
| `DAMAGED` | The watch has the file and can't read it now: ask once in each later sync. To an `AckFile`: it can't read the file's record or could not write that you have the file, though it may have. Acknowledge again in the next sync. |
| `DIFFERS` | The bytes acknowledged are not the watch's. Keep your copy, and stop wanting the file: a later list gives it again if the watch has other bytes. |
| `NO_HELLO` | Begin again, as above. |
| `UNSUPPORTED`, `PROTOCOL` | This watch can't. Don't ask again on this connection. |
| `MALFORMED` | A mistake in the client. |

A message too damaged or too long to have a readable `id` gets the `malformed` event instead.

## Files

A watch that serves files names requests 4, 5 and 6. Its files are finished workouts, as FIT files.
Go by the files you hold, not by what the watch says was synced: then a new or restored client gets
everything, and none depends on another.

A file's `id` is its name for good. Show people its low 32 bits as eight lower-case hex digits, as
the watch does, but compare the whole of it.

**List** with `ListFiles`, first with an empty `cursor`, then with the one each page brings, while
`more` is set. A page may be empty and not the last. If `more` comes with the cursor you just sent,
stop.

- Keep the last page's cursor. The next sync starts there, and is given only what is new. To get back
  a file you held and lost, start from an empty cursor. Whether you want that is up to you.
- Files come in no order, and one may come more than once. The last `READY` entry of a file holds, in
  this list or a later one, until you hold those bytes or are answered `NOT_FOUND`. Any other state
  holds only for the list it came in, beside a `READY` one and not in its place: every list gives it
  again, or counts it in `unread`. So one missing from a list means nothing.
- What a list has given as `READY` it does not give again. So write down, with the cursor and before
  reading any file, which of those you still want. The others need no note, unless you want to tell
  when one is lost. Leave alone a state or kind you don't know.
- Ask for the newest first, but last for those that were `BUSY` ten times or had no answer, the one
  that was so longest ago before the others. Write that order down too, or one file could keep the
  rest from coming.
- An `ON_DEMAND` file that was `BUSY` ten times is the first to ask for in the next sync: the watch
  goes on making it, and starts again if another comes between. Write that down too.
- A file missing from a list is no reason to delete your copy.
- `FilesChanged` says that files became `READY` since your last list began, whatever came of it: list
  again.
- Unless `archive` is `ARCHIVE_READY`, no `READY` file can be read or acknowledged now. Keep wanting
  them.

**Read** with `ReadFile`, giving the `record` it was listed with, from offset 0, adding each chunk's
length, until you have `size` bytes. Chunks vary in length. To resume, on this connection or a later
one, ask from where you stopped.

**Check** the length and the CRC-32 before keeping the file. If they are wrong, throw the bytes away
and still want the file. After three such tries, make it one a day. This goes for every download, also
of a file of which you hold other bytes.

**Acknowledge** with `AckFile` once the file is safely stored, stating the size and CRC-32 of what you
stored. This is optional. The watch drops its oldest file when it needs room, acknowledged or not; it
only stops warning of the loss.

An **`ON_DEMAND`** file is made as you read it, and can be read whatever `archive` says. It has no size
or CRC-32 until the chunk that carries `end`, and may have others the next time, so start it from
offset 0 each time.

- Read it only if the current list gives it, you hold no file of its `id`, and you can't have it as
  `READY`: you don't want it as that, `archive` is not `ARCHIVE_READY`, or the answer was `NOT_FOUND`
  or `DAMAGED`. One you want as `READY` too you still want when the archive is back, unless it is the
  same bytes.
- If you hold one and it is not `synced`, acknowledge the newest you hold. If that `DIFFERS`, read it
  again, once in that sync, keep both and acknowledge the new one.

### A whole download

One workout of nine bytes, `123456789`, with 20-byte writes. `>` is a write to Control, `<` a
notification from Events, in hex.

```text
> 072a040000                                start, seq 0x2a07
> 082a010f0008f40312160a0d77726973742d7379  id 500, Hello from "wrist-sync.py" "2",
> 092a020c006e632e707912013218022002        protocol 2 to 2
< 0000001b000a1908f403121408021205302e382e301a0502030405062202010f
                                            to 500, protocol 2, firmware "0.8.0", requests 2 to 6, events 1 and 15
> 0a2a00050008f5032200                      id 501, ListFiles from the beginning
< 01000031000a2f08f503222a0a20093d2c1b0a800543691001180120808b8cca062809352639f4cb38074840505e1204c0ffee012001
                                            to 501, 0a1b2c3d in record 7: squash, 9 bytes, CRC-32 cbf43926;
                                            cursor c0ffee01, no more, archive ready
> 0b2a010f0008f6032a0b093d2c1b0a8005436910  id 502, ReadFile 0a1b2c3d
> 0c2a02010007                              in record 7, from 0
< 02000012000a1008f6032a0b0a09313233343536373839
                                            to 502, nine bytes
> 0d2a010f0008f7033212093d2c1b0a8005436910  id 503, AckFile 0a1b2c3d
> 0e2a020800071809252639f4cb                in record 7: 9 bytes, CRC-32 cbf43926
< 03000007000a0508f7033200                  to 503, acknowledged
```

## Checking a client

[`vectors/messages.json`](vectors/messages.json) has messages beside their encoding,
[`vectors/frames.json`](vectors/frames.json) messages split into frames and what a receiver makes of
good and bad ones, and [`vectors/takeover.json`](vectors/takeover.json) what a client hears when
another program uses its connection, and where it stops.
