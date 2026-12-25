# Operating the managed signs

[The same processes as diagrams](flows.md)

Site staff handle the relay and displays on site. The despot signs in to the private Politburo GUI to approve
devices and change assignments. The example site is North Gallery, with an Entrance sign.

## Enroll a relay

1. In Politburo, open **Relay management** and copy **Relay enrollment URL**. Open the enrollment window.
2. Paste the URL into the relay's Politburo page and submit the enrollment. Check that the relay has
   network access and a valid clock.
3. Compare the full device HTTPS certificate fingerprint on both screens. Match the relay ID and six-digit
   code to its pending row. The row lists the relay's displays, and the relays behind it over LoRa with theirs. They
   are accepted with it unless you untick **Accept these displays**. Choose which settings to import and approve.
4. Let the relay finish enrollment and reconnect. Open its Politburo page and check **Broker availability**
   and **Relay delivery**. If it stays pending, check the device URL, the relay clock and its connection
   diagnostics. [Deployment and commissioning](deployment.md#enrollment-and-backup-commissioning)
5. Create **North Gallery** under **Sites** if needed, then select it under **Site** on the relay page and
   save. Use **No site** to remove a relay from a site. A site must be empty before you can delete it.

## Remote relays over LoRa

A relay for a place without a network is paired over LoRa with one that has it, its bridge. That is done on the two
relays, with their admin tokens. Once the bridge is enrolled, the remote relay appears in **Fleet** by itself, marked
**Over LoRa through** the bridge, with the displays you saw when you approved the bridge. Those of a relay marked **Not
heard from yet** there, or paired with a bridge that was enrolled before, wait for approval on its page.

- Assign its content, settings, site and displays on its own page as for any relay. It starts with the settings it had,
  and with the bridge's site and content if it had none here.
- Its Wi-Fi profiles, if it has any, are set on the relay itself.
- Its backups arrive over LoRa, about 15 minutes after the last change.
- Changes take seconds, longer over a weak link. Its status is as old as the bridge's checks, every 5 minutes by
  default.
- Fleet and its page show the LoRa signal both ways: how the bridge hears it, and how it hears the bridge. A short press
  of BOOT on either relay [measures it now](flows.md#check-the-lora-signal).
- While the bridge is offline or revoked, the remote relay counts as offline and shows its last content.
- To remove it, use **Revoke access** on its page. It keeps its last content. To restore that identity, enroll the
  relay directly over Wi-Fi and approve it in Politburo. Each bridge has eight enrollment slots. A relay still
  occupies a slot when Fleet says **No longer paired with its bridge**. Revoking the relay frees the slot.

[What the relays do](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md#remote-relays-over-lora)

### Firmware for a remote relay

Firmware is too large for LoRa. A remote relay with Wi-Fi of its own fetches it over that. One without takes a visit:

1. Under **Relay management › Service Wi-Fi**, once, enter the name and password of a network you can bring along, such
   as your phone's hotspot. It must be on 2.4 GHz; on an iPhone turn on *Maximise Compatibility*. The password is
   visible there, as displays and relays get it too. A relay can have a network of its own on its page.
2. Upload the firmware and assign it on the relay's page, or let the relay follow the latest. Update the bridge first:
   the remote relay's image says **Waiting for … to be updated first** until then.
3. When **Fleet** says **Firmware waiting for a visit**, go there and switch the hotspot on. The relay looks for it
   every 20 seconds or so. The hotspot needs a route to Politburo's device listener, so a listener that only a site's
   own network reaches needs a VPN on the phone that its hotspot shares, or a router brought along.
4. Watch the relay's screen: connected, the download in percent, the restart, then **DONE**. It takes a minute or two.
   Displays then fetch theirs from the relay at their next check-ins, without the hotspot.

The relay restarts into its new image and keeps it only if it reaches its bridge within 30 minutes; otherwise it goes
back to the old one. Its page shows the last visit.

## Pair and name the Entrance sign

1. Press green on the new sign and read the six-digit code it shows. Someone on site can read it to you.
2. Open **Display pairings** on the North Gallery relay's Politburo page. Under **Pair a display** type the code,
   name it `entrance` and select **Pair**. Politburo sends the code to the relay, which opens its pairing window
   for five minutes, and the page follows the window. When the sign pairs it is approved as `entrance` at once:
   typing its code was the approval. If the name is taken by then, the sign keeps the relay's name for it or its
   default name; rename it under **Approved**.
3. If pairing fails three times the relay closes the window and the sign draws a new code. Use **Cancel pairing**
   to stop a window you opened. The form needs relay firmware that offers it, the relay online and Politburo
   connected to the broker; otherwise the page says why.
4. **Fallback:** type the code on the relay's local **Displays** page instead. The sign then waits under
   **Pending** on the relay's Politburo page: match its display ID, name it and approve it. The display starts
   receiving managed content after the relay takes the approved list and the display checks in again.
5. Use **Approved display status** to check the last check-in and whether settings are adopted. Use simple
   names during a mixed firmware rollout. [Relay and display settings](service.md#managed-settings-and-check-in-cadence)

## Publish and check content

1. Open **Content**, create or edit an item such as **Gallery hours**, and preview it for the E1002. Save it.
2. On the relay page choose that item under **Default content** and select **Assign default**.
3. In **Relay delivery**, compare the published and accepted revisions. **Delivered** means the relay accepted
   the broker's last acknowledged revision. If another revision is awaiting publication, wait for that too.
4. On **Fleet**, the relay's row names its default content and counts the displays that show the latest content;
   none count while the relay has not taken it. A relay cannot push to its signs: each sign takes new content at its
   next check-in, by default within 30 minutes on battery or a minute on USB. Press green on a sign to check in at
   once. For one sign, check its **Applied current content** field. This is the
   evidence that the panel applied the relay's current frame. **Prior evidence** under broker availability has
   no transition time. **Missing** on a display means its last check-in is past its confirmed interval plus
   maximum jitter. A display with no confirmed cadence shows an unknown deadline.

## What the pages show

- **Fleet** is the front page. It lists the relays by site, those without one last: **No site**, or **All relays** while
  no site exists. Each site counts missing signs and relays with pending content or settings. Named relays come first in
  hostname order, then the others by ID.
- A relay's status older than three heartbeat intervals marks it **Missing**. A remote relay is offline with its bridge.
- Expand **Display status** in Fleet, or open a relay, to see each display's check-in, power, settings and content.
  Power says how long a display has run on battery, since when, and when its battery was last full.
- **Relay delivery** on the relay's page shows published and accepted revisions of content, settings and the display
  list, with the relay's reason if it refused one.
- Relays that report their Wi-Fi address link to their own web page. The same places show where a relay connects from:
  the source address of its HTTPS requests and, with `ipaddress = "%a"` in RMQTT's login callback, of its broker
  connection. Behind NAT this is the site's public address.
- **Firmware rollout** compares assigned and reported files by version and build, and flags invalid packages and
  rollbacks. **Relay management** lists the uploads, newest first, with the number of relays using each. Unused files
  can be deleted.
- The pages update themselves while the tab is visible. Every ten seconds they read a change counter
  (`GET /api/v1/changes`) and refetch themselves only when it moved, and once a minute for what changes with time. Open
  sections stay open, and a form you are editing is left alone until you save or reset it.
- A mistake in a form is marked at the field, and what you typed stays.

## Retire a sign or decommission a relay

- To retire an available sign, blank it first if it should leave service with a blank panel. Confirm application,
  then use **Remove** on the relay to clear the BLE association. In Politburo select **Retire after BLE Remove**
  for that display. Check that it is under **Retired** and the updated display list reached the relay.
- For a planned relay decommission, retire its signs first. On the relay's Politburo page, open **Revoke access**,
  enter the exact relay ID and reason, then revoke. Check **Revoked** and the broker disconnect result.
- **Revoke a lost or stolen relay immediately.** Check that Politburo confirms the broker disconnect. The relay
  and signs may keep their last cached frame. [Revocation](service.md#revoke-a-relay)

## Download a backup and replace a failed relay

1. In Politburo open the relay's **Backups** panel. Pick the latest appropriate entry by date and firmware and
   select **Download archive**. Store the file privately. It contains credentials and BLE bonds.
2. Confirm that the failed relay is off the network. On the replacement's local admin UI, restore the archive. A
   replacement restored this way takes over the same relay ID, credentials and display associations.
3. Check in as usual, then verify the relay's revision check, broker session, delivery and display check-ins in
   Politburo. Keep the failed unit off the network if it returns to service in a repair lab.
4. For a stolen relay or compromised credentials, provision a fresh identity and pair its displays again.
   Assign the replacement to the site on its relay page.
   [Replacement and archive handling](deployment.md#local-and-host-recovery)
