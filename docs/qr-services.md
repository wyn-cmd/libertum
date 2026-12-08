# QR image services (parked)

Status: **built (2026-12-07)** after the maintainer's own test showed the AO3 `<pre>` block comes out ragged. Settings > "QR codes in AO3 chapters" offers None (default), goQR.me and QR Gen. Picking a service only picks it: it is used once the writer presses "I understand, use …" under the notice below, picking another service switches the current one off until that one is acknowledged, and the AO3 export (`ao3_fragment_with`) writes an address for that one service only (`Settings::qr_service`, never set without the acknowledgement). Libertum itself sends nothing: the address is text in the chapter, and each reader's browser fetches the picture. The beta reader shows a placeholder line instead of loading it. Address forms are in `libertum-qr/src/service.rs`: lowest error correction, a 2-module quiet zone and an exact whole-pixel size (5 px per module); both services were checked live with dummy text for exact size and for decoding (`rqrr`). Without a provider the `<pre>` text block is gone: an exported chapter says `[QR Code]` where the code goes, and the beta reader shows "[QR Code unavailable on AO3 without a provider]" as a link that opens the reader's settings (which hold the provider section). Text over 800 bytes also gets `[QR Code]`.

## How it works

AO3 allows `<img src="https://...">` in chapter text (https or http only; no `data:`, no local files; checked in AO3's sanitiser, see docs/decisions.md 2026-12-07). A service that returns a PNG from a plain GET address can therefore stand in for the picture: the QR text goes into the address, and each reader's browser fetches the image from the service when the chapter loads. Nothing is hosted by the writer.

## Candidates

Checked 2026-12-07 by a web search and, for the first two, one live request with dummy text ("hello-test"): both returned a PNG that a QR reader (`rqrr`) decoded back to the text. The rest are vendor claims, **not tested**.

| Service | Address form | Checked | Notes |
|---|---|---|---|
| goQR.me (`api.qrserver.com`) | `https://api.qrserver.com/v1/create-qr-code/?size=300x300&ecc=L&margin=2&data=TEXT` | live: 200, `image/png`, 401 bytes, decoded | Long-running, no key. Its privacy page says API logs record that a request happened but not its content, no cookies, and generated images are deleted about 30 seconds after delivery. No current terms or date found. Takes error correction (`ecc`) and margin, so it fits our "smallest, low correction" choice. |
| QR Gen (`qrgenapp.com`) | `https://qrgenapp.com/api/qr?data=TEXT&format=png&size=PX&ec=L&margin=2` | live: exact size honoured, decoded | Says payload is not logged or stored, anonymised metadata is; rate limits by IP, edge cached. Default image is 768 KB, so Libertum always sends `size` (a 165 px picture is small). |
| QRCGen (`qr.qrcgen.com`) | not checked | no | Says the `data` parameter is not logged; results cached on Cloudflare (canonical addresses for a year). |
| EventPics QR Code API (GitHub `eventpics/qr-code-api`) | not checked | no | Says query strings are not logged; advises against sensitive data in URL requests. Rate limits on freshly drawn images. |
| QRlanza, qrmake.dev, in.bio, u2l.ai, QRCraft | not checked | no | qrmake.dev says requests may fail under load (shared infrastructure). QRlanza's daily limit is given as 20 and as 100 per IP by different pages. Do not use without checking. |

## What the writer must be told (for the Settings section)

- It is a third-party web service, not Libertum or AO3.
- The text of the code is part of the image address, so the service (and anything between it and the reader) can see it; every reader's browser also contacts the service, and it can see their address.
- If the service changes, limits or closes, the picture in the posted chapter breaks, and Libertum cannot fix a work already posted.
- Do not put anything private in a code that uses a service.
- Readers who hide images will not see it.

## Still open

- Which services to offer, and whether the writer may type their own address template (`{text}` placeholder, https only).
- Image size and error correction asked for (smallest that scans).
- Whether the picture goes in a `<p align>`/`<div align>` like the text block (it should: `align` is allowed on every element).
- The beta reader cannot load web images offline; it would show a placeholder box and the address.
