# Flows, step by step

How the parts work together, in diagrams. The **despot** is Politburo's administrator. **Site staff** are the people who
can see and touch the relay and its displays.

| Flow | When |
|---|---|
| [The parts and their links](#the-parts-and-their-links) | To see who talks to whom |
| [Enroll a relay](#enroll-a-relay) | A relay is to be managed by Politburo |
| [Pair a display from Politburo](#pair-a-display-from-politburo) | A new display at a managed relay, the usual way |
| [Pair a display on the relay's page](#pair-a-display-on-the-relays-page) | A relay on its own, or no way to reach Politburo |
| [Pair two relays over LoRa](#pair-two-relays-over-lora) | A place without a network |
| [Check the LoRa signal](#check-the-lora-signal) | To find a good place for a remote relay, or test the range |
| [A remote relay joins Politburo](#a-remote-relay-joins-politburo) | After LoRa pairing |
| [Content reaches the panel](#content-reaches-the-panel) | New or changed content |
| [A display between check-ins](#a-display-between-check-ins) | Battery and USB power |
| [Firmware updates](#firmware-updates) | New versions for relays and displays |
| [Wi-Fi changes](#wi-fi-changes) | New networks for a relay, or wrong ones |
| [Backup and replacement](#backup-and-replacement) | A relay breaks |
| [When something is away](#when-something-is-away) | Outages, and lost or stolen relays |

## The parts and their links

```mermaid
flowchart LR
    despot(["Despot's browser"]) -- "HTTPS" --> pb["Politburo"]
    pb <--> broker[("MQTT broker")]
    broker <-- "MQTT over TLS:<br/>content, settings, status" --> bridge["Relay<br/>(here also a bridge)"]
    bridge -- "HTTPS: enrollment,<br/>firmware, backups" --> pb
    d1["Display"] -- "BLE check-in" --> bridge
    bridge <-. "LoRa: content, settings,<br/>status, backups" .-> remote["Remote relay"]
    d2["Display"] -- "BLE check-in" --> remote
    remote -. "HTTPS during a visit:<br/>firmware over Service Wi-Fi" .-> pb
```

- Relays always connect outwards. Politburo never has to reach into a site's network.
- Displays start every BLE visit. A relay cannot wake one.

## Enroll a relay

```mermaid
sequenceDiagram
    actor S as Site staff
    participant R as Relay
    participant P as Politburo
    actor D as Despot
    D->>P: Open the enrollment window (15 min)
    S->>R: Overview › Politburo: paste the enrollment URL
    R->>P: Request with a six-digit code, its displays<br/>and the remote relays behind it
    Note over R: remembers Politburo's certificate
    R-->>S: Shows the code and the certificate fingerprint
    P-->>D: Pending row with the same code and everything behind the relay
    D->>P: Compare the code, choose what to import, approve
    R->>P: Collect the credentials
    R->>R: Test the broker connection with them
    R->>P: Confirm
    Note over R: managed, its local settings are locked
    P-->>R: Content, settings and the display list over MQTT
```

- The approval also accepts the displays and remote relays shown, unless you untick **Accept these displays**.
- If anything fails or the relay restarts before it confirms, it stays as it was.

[Steps for the despot](operator.md#enroll-a-relay)

## Pair a display from Politburo

One step for the despot: typing the code pairs the display, names it and approves it.

```mermaid
sequenceDiagram
    actor S as Site staff
    participant X as Display
    participant R as Relay
    participant P as Politburo
    actor D as Despot
    S->>X: Press green
    X-->>S: Shows CODE 123 456
    S->>D: Reads the code out
    D->>P: Relay page › Pair a display: code and name
    P->>R: Pair command over MQTT
    Note over R: opens its pairing window for 5 min
    X->>R: Pair over BLE, both sides prove the code
    R->>P: This display paired for your request
    P->>P: Approve it under the given name
    P-->>R: New display list
    X->>R: Check in, 30 s after pairing at first
    R-->>X: Settings, name and content
    X-->>S: Shows the content
```

- After three failed attempts the relay closes its window and the display shows a new code.
- The despot can cancel while the window is open.

[Steps for the despot](operator.md#pair-and-name-the-entrance-sign)

## Pair a display on the relay's page

```mermaid
flowchart TD
    A["Press green on the display"] --> B["The display shows a six-digit code"]
    B --> C["Type it on the relay's Displays page"]
    C --> D{"Codes match?"}
    D -- "no: a new code after 3 failures" --> B
    D -- yes --> E["Paired over encrypted BLE"]
    E --> F{"Is the relay managed?"}
    F -- no --> G["Content at once"]
    F -- yes --> H["Politburo lists it under Pending"]
    H --> I{"Despot decides"}
    I -- "approve and name" --> J["Content at the next check-in"]
    I -- reject --> K["Removed at the next check-in"]
```

A display belongs to one relay. To move it, reset it first: hold left + middle for 10 seconds, then press green.

## Pair two relays over LoRa

The **bridge** is the relay with a network, the **remote relay** the one without. The remote relay needs no page,
network or token for this.

```mermaid
sequenceDiagram
    actor A as Administrator
    participant B as Bridge
    actor S as Person at the remote relay
    participant R as Remote relay
    A->>B: Overview › LoRa: pair a remote relay
    Note over B: LoRa on, calls for 5 min
    S->>R: Hold BOOT for 3 s
    R-->>S: Asks about the LoRa antenna
    S->>R: Press BOOT again within 15 s: it is attached
    Note over R: LoRa on, listens
    B->>R: Call
    R-->>B: Answer
    R-->>S: Shows a six-digit code
    S->>A: Reads the code out
    A->>B: Type the code
    B->>R: Key exchange, both sides prove the code
    Note over B,R: paired with a new random key of their own
```

- LoRa is off until you ask for it, because sending without an antenna can damage the radio.
- The code and the key are never sent over the air. After a wrong code the remote relay shows a new one, three in all.
- A bridge has up to 8 remote relays, and a remote relay has one bridge.

## Check the LoRa signal

A short press of BOOT on the remote relay measures both directions. It needs no display, network or page.

```mermaid
sequenceDiagram
    actor S as Person at the remote relay
    participant R as Remote relay
    participant B as Bridge
    participant P as Politburo
    S->>R: Press BOOT briefly
    R-->>S: Asking...
    R->>B: Ask me now
    Note over B: measures this
    B->>R: Check, and how well it heard the relay
    Note over R: measures this
    R-->>S: Both signals, or No answer after three tries
    R->>B: Answer, and how well it heard the bridge
    B->>P: Both signals, if managed
```

The screen then shows, for example:

```text
LoRa 334455  dBm  SNR
Here now     -97    4
Home now    -101    1
```

- **Here** is how the relay hears its bridge, **Home** how the bridge hears the relay. The lower SNR sets the range:
  above 5 dB is solid, below 0 dB expect repeats, and at about −10 dB the link ends.
- Between presses the bridge asks every 5 minutes by default. **Home** is then from the contact before, as its age says.
- After **No answer** the last values stay, with their age.
- Pressed on the bridge, BOOT asks all its remote relays.
- For a range test, take the relay with its LoRa antenna and a power bank along, and press BOOT at each place.

## A remote relay joins Politburo

```mermaid
flowchart TD
    A["Two relays paired over LoRa"] --> B{"Is the bridge managed?"}
    B -- "not yet" --> C["The remote relay shows the bridge's content"]
    C --> D["The bridge is enrolled:<br/>its approval covers the relays and displays behind it"]
    B -- yes --> E["Enrolled through its bridge, without another approval"]
    D --> F["Own relay in Fleet, marked Over LoRa through its bridge"]
    E --> G["Its displays wait for approval on its page"]
    G --> F
    F --> H["Own content, settings, displays and backups, all over LoRa"]
```

- A remote relay that the bridge had not heard from when it was enrolled joins later, and its displays wait for
  approval.
- It holds no credentials. The bridge speaks for it, so it is offline when its bridge is.
- Its own Wi-Fi, if it has any, is set on the relay itself.

[More about remote relays](operator.md#remote-relays-over-lora)

## Content reaches the panel

```mermaid
sequenceDiagram
    actor D as Despot
    participant P as Politburo
    participant R as Relay
    participant X as Display
    D->>P: Save content and assign it to the relay
    P->>R: Content over MQTT, kept by the broker
    R->>R: Store it and draw the picture
    R-->>P: Accepted
    Note over P: Delivered
    X->>R: Next check-in, or green pressed
    R-->>X: The new picture
    X->>X: Check, store, refresh the panel (about 30 s)
    X->>R: This picture is on the panel
    R-->>P: Applied
    Note over P: Up to date
```

- The broker keeps the latest content, so a relay that was offline gets it when it returns.
- Behind a bridge the same messages take one more hop over LoRa. The remote relay draws the picture itself.
- If the display already has the same picture, nothing is sent or redrawn.

## A display between check-ins

```mermaid
flowchart TD
    A["Check in: report state, get settings, content, firmware"] --> B{"USB power?"}
    B -- no --> C["Deep sleep, about 30 min"]
    C -- "timer or button" --> A
    B -- yes --> D["Stay awake, 1 to 3 min"]
    D -- "time is up or a button" --> A
    D -- "USB unplugged" --> E["Note the time"]
    E --> A
    D -- "nightly refresh due" --> F["Restart and redraw"]
    F --> A
```

- The nightly refresh, at 3:00 by default, keeps the panel healthy. It happens on battery too.
- The intervals are the defaults. The despot sets them for each relay's displays.
- If the relay cannot be reached, the display keeps its picture and tries again at the next check-in.

## Firmware updates

Politburo holds the files. The despot assigns a version to each relay, or lets it follow the latest.

```mermaid
flowchart TD
    A["Upload a relay image or display package"] --> B["Assign it, or relays follow the latest"]
    B --> C{"Relay image for a<br/>remote relay?"}
    C -- yes --> D["Politburo holds it until<br/>the bridge runs that version"]
    C -- no --> E["The relay learns of it<br/>over MQTT or LoRa"]
    D --> E
    E --> F{"Does the relay have Wi-Fi?"}
    F -- yes --> G["Fetches the file over HTTPS,<br/>checks size and SHA-256"]
    F -- no --> H["Waits for a visit<br/>with the Service Wi-Fi"]
    H --> G
    G --> I["Relay image:<br/>installs it and restarts"]
    G --> J["Display package:<br/>offers it at check-ins"]
```

Update Politburo first, then relays, then displays. A bridge always comes before its remote relays, and Politburo sees
to that itself.

### A relay installs its image

```mermaid
flowchart TD
    A["Image in the spare slot, checked"] --> B["Wait until no display is connected"]
    B --> C["Restart into the new image, on trial"]
    C --> D{"Healthy after 15 s?<br/>Remote relay: bridge reached within 30 min?"}
    D -- yes --> E["Keep it, report Running"]
    D -- "no, or it crashes" --> F["Back to the previous image,<br/>report Rolled back"]
    F --> G["Not tried again until another file is assigned"]
```

### A display updates through its relay

```mermaid
sequenceDiagram
    participant P as Politburo
    participant R as Relay
    participant X as Display
    P-->>R: Assigned display package
    R->>P: Fetch it over HTTPS
    Note over R: kept in flash, also over a restart
    X->>R: Check-in: any firmware for me?
    R-->>X: Newer version for your model
    loop until complete, resumes after a break
        X->>R: Next part
        R-->>X: Part of the package
    end
    X->>X: Check it, restart into it on trial, no redraw
    alt reaches the relay within 3 tries
        X->>R: Check-in with the new version
        Note over X: keeps the new version
    else does not
        Note over X: goes back and never takes that package again
    end
```

- One display at a time. The others get their turn at later check-ins.
- A display on a low battery skips the update until it has more charge or USB power.
- New content goes first, firmware at a check-in without any.

### A visit to a remote relay

Firmware is too large for LoRa. A remote relay without Wi-Fi fetches it from a network you bring along.

```mermaid
sequenceDiagram
    actor V as Visitor
    participant R as Remote relay
    participant P as Politburo
    Note over P: Fleet says "Firmware waiting for a visit"
    Note over R: looks for the Service Wi-Fi about every 20 s
    V->>V: Switch on the phone's hotspot (2.4 GHz)
    R->>P: Fetch the files over the hotspot
    R-->>V: Screen: download in percent, restart
    R-->>V: Screen: DONE, you can leave
    Note over R: leaves the hotspot a minute later
    Note over R: displays update later over BLE,<br/>without the hotspot
```

The name and password of that network are set once under **Relay management › Service Wi-Fi** and reach the relay over
LoRa. [Preparing a visit](operator.md#firmware-for-a-remote-relay)

## Wi-Fi changes

A wrong password must not cut a relay off for good, so every change is a trial.

```mermaid
flowchart TD
    A["New networks from Politburo,<br/>or a local override on the relay's page"] --> B["The relay restarts and tries them"]
    B --> C{"Politburo's broker reached<br/>within 10 min?"}
    C -- yes --> D["They stay"]
    C -- no --> E["Back to the networks that worked"]
    E --> F["Shown on the relay's page here and on its own"]
    D -- "a local override" --> G["Until the despot next saves<br/>the relay's settings"]
```

## Backup and replacement

```mermaid
flowchart TD
    A["Settings, displays or pairings change"] --> B["The relay uploads a full backup by itself"]
    B --> C["Politburo keeps it, 30 days by default,<br/>and always the latest"]
    C --> D["The relay breaks"]
    D --> E["Despot downloads the archive"]
    E --> F["On the new relay's page: Maintenance ›<br/>Restore to replacement hardware"]
    F --> G["It takes over identity, credentials and displays.<br/>No new enrollment or pairing"]
```

- Never run the old and the new relay at the same time. They have the same identity.
- An archive contains Wi-Fi passwords, credentials and display pairings. Store it privately.
- A remote relay's backup goes over LoRa, about 15 minutes after the last change.

[Steps for the despot](operator.md#download-a-backup-and-replace-a-failed-relay)

## When something is away

| What is away | What goes on | Afterwards |
|---|---|---|
| Politburo or the broker | Relays serve their last content and settings | They reconnect by themselves and take what is new |
| A relay | Displays keep their picture and try at every check-in | They catch up at the next one |
| A bridge | Its remote relays and their displays show the last content | The bridge passes on what is new |
| Power at a display | The picture stays on the panel | It redraws at start-up and checks in |

A lost or stolen relay is revoked:

```mermaid
flowchart LR
    A["Despot revokes the relay,<br/>with its ID and a reason"] --> B["Written to a journal<br/>outside the database"]
    B --> C["Credentials refused,<br/>broker connection cut"]
    C --> D["The relay and its displays<br/>keep only their last picture"]
    C --> E["Enroll a replacement anew,<br/>pair its displays again"]
```

[Retire a sign or decommission a relay](operator.md#retire-a-sign-or-decommission-a-relay)
