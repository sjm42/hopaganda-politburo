# Operating the managed signs

Site staff handle the relay and displays on site. The despot signs in to the private Politburo GUI to approve
devices and change assignments. The example site is North Gallery, with an Entrance sign.

## Enroll a relay

1. On the relay's local admin page, enter the device HTTPS URL for this installation. Check that the relay has
   network access and a valid clock.
2. In Politburo, open **Relay management** and open the enrollment window. Submit the enrollment on the relay.
3. Compare the full device HTTPS certificate fingerprint on both screens. Match the relay ID and six-digit
   code to its pending row. Choose which settings to import and approve the row.
4. Let the relay finish enrollment and reconnect. Open its Politburo page and check **Broker availability**
   and **Relay delivery**. If it stays pending, check the device URL, the relay clock and its connection
   diagnostics. [Deployment and commissioning](deployment.md#enrollment-and-backup-commissioning)
5. Create **North Gallery** under **Sites** if needed, then select it under **Site** on the relay page and
   save. Use **Unassigned** to remove a relay from a site. A site must be empty before you can delete it.

## Pair and name the Entrance sign

1. Open a physical pairing window on the North Gallery relay and pair the sign using the normal BLE procedure.
2. Open **Display pairings** on that relay's Politburo page. Match the display ID in **Pending**, name it
   `entrance` and approve it. The display starts receiving managed content after the relay takes the approved
   list and the display checks in again.
3. Use **Approved display status** to check the last check-in and whether settings are adopted. Use simple
   names during a mixed firmware rollout. [Relay and display settings](service.md#managed-settings-and-check-in-cadence)

## Publish and check content

1. Open **Content**, create or edit an item such as **Gallery hours**, and preview it for the E1002. Save it.
2. On the relay page choose that item under **Default content** and select **Assign default**.
3. In **Relay delivery**, compare the published and accepted revisions. **Delivered** means the relay accepted
   the broker's last acknowledged revision. If another revision is awaiting publication, wait for that too.
4. On **Fleet** or the relay page, check the Entrance sign's **Applied current content** field. This is the
   evidence that the panel applied the relay's current frame. **Prior evidence** under broker availability has
   no transition time. **Missing** on a display means its last check-in is past its confirmed interval plus
   maximum jitter. A display with no confirmed cadence shows an unknown deadline.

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
