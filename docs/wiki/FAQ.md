# FAQ

**Do members need Hardpoint to sign up?**
No. Signing up, choosing a unit and every role and seat change happen in the portal. Hardpoint is
needed only on event day, to send a member's own card.

**Can someone watch an event without Hardpoint?**
Yes. Any signed-in member of an open event can open its [Live board](Live-board.md) in a browser.
They see the cards their seat allows, but send no card of their own.

**Does CIC store our status cards?**
No. Cards are kept in memory only, to pass them on, and never written to disk. CIC stores
accounts, events and their structure, and deletes an event's data 7 days after it ends.

**Can an admin see every event's cards?**
Not as an admin. A server admin with no role in an event receives none of its cards. To watch an
event, they take a role in it like anyone else.

**What happens when I rotate the CIC sign-up code?**
Only new sign-ups stop. Everyone already known keeps their account and their events.

**Someone leaked their password. What do I do?**
Press **Reset** on their account. The old password stops at once, their sessions and Hardpoint
link end, and you get a one-time code to pass them.

**Can I reset passwords by email?**
No. There is no email in CIC: an admin's one-time code does it.

**Who can change roles and seats?**
The event's admiral anywhere in the event, a commander within their own unit, and admins. There
is no approval step.

**Can a member be in two units?**
They sit in at most one ship, squadron or squad. Lead roles (captain, commander) are given by
the admiral or a commander over that unit.

**A member is signed up for two events that are open at once. What happens?**
Hardpoint asks which event to join when they paste a connection code.

**Do I need a real certificate for the fleet port?**
No. Hardpoint trusts the server's identity key, not the certificate, so the self-signed one CIC
makes is fine. A real one works too and can renew freely.

**Can I put the fleet port behind an HTTP proxy?**
Not one that terminates TLS: that breaks every connection. Use a plain TCP path or a TCP
passthrough proxy. The portal, on the other hand, should sit behind a TLS proxy or tunnel.

**We moved the server to another host. Do members need new codes?**
No, if the host name and `identity.key` came with it. Keep both: a new identity key breaks every
link.

**Do members need to hard refresh after an upgrade?**
No. Asset addresses change with each build, pages are never cached, and an open Live board offers
**Reload** when the server runs a newer build.

**Can our members fly without a CIC?**
Yes. Hardpoint can host a small peer-to-peer fleet from one player's PC, with no units or roles.
