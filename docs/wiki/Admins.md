# Admins

Admins run the CIC: accounts, the CIC sign-up code, events and the server page. An admin is an
ordinary account with the admin flag. Everyone, admin or not, signs in to the same portal.

![The portal's sign-in page](../screenshots/portal-sign-in.png)

## The first admin

A new CIC has no accounts. On its first start it prints a block marked `CIC FIRST ADMIN SETUP`,
with a one-time setup code, to standard output. In a container that is the container log.

1. Read the code: `docker logs cic`.
2. Within 10 minutes, open the portal at its HTTPS address, such as `https://cic.example.org/`.
   It goes to the setup page.
3. Enter the setup code, then choose the first admin's username and password (12 characters or
   more). Press **Create the first admin**.

The code works once, for 10 minutes, and is never written to disk or to the log stream. For a new
one, restart the relay. Anyone who can read the container log in those 10 minutes could claim the
first admin, so keep the log private and do this at once.

![The first admin setup page with the setup code field](../screenshots/first-admin-setup.png)

## Accounts

The **Accounts** page lists every known user: "N of at most M".

![Accounts filtered to those with Hardpoint connected](../screenshots/accounts.png)

### Search and filter

- **Search** by username or handle.
- **Admin**: admins or not. **Status**: revoked or active. **Came in by**: the CIC sign-up code, an
  event code, or added by an admin. **Hardpoint**: connected or not.
- The page shows "N of M accounts". **Clear** resets the filters.

The filters are plain links, so a filtered list can be bookmarked and works without scripts.

### Add a user

1. Under **Add a user**, type a **Username** (3 to 32 letters, digits, `.`, `_` or `-`) and,
   if you like, a **Handle** (the name on fleet cards). Tick **Server admin** to make them an
   admin.
2. Press **Add user**. The page shows a one-time code, valid 24 hours.
3. Pass the username and code to the person privately.
4. They sign in with their username and that code in place of a password, and choose their
   password.

Admins can add users even when the CIC is at its account limit.

### Reset a password

There is no email and no reset link.

1. Find the account and press **Reset**.
2. Pass on the one-time code it shows.
3. For 10 minutes, the sign-in page takes that username and code in place of the password and
   goes straight to choosing a new one.

Reset stops the old password at once, ends the user's sessions and their Hardpoint connection, so
it also serves after a leaked password. The code works once. If it runs out unused, the account
cannot sign in until you reset it again.

![An account after Reset, with its one-time code shown](../screenshots/account-reset-code.png)

### Other account actions

| Button | What it does |
|---|---|
| **Revoke** / **Enable** | Revoke ends the user's sessions and Hardpoint connection and refuses sign-in, until you enable the account again |
| **Make admin** / **Remove admin** | Gives or takes the admin flag. The last admin cannot be removed or revoked |
| **Delete** | Removes the account from every event. It asks for your password |

## The CIC sign-up code

One code for the whole CIC, safe to paste into your community's channel. New users sign up with
it at the portal's `/signup` page. It is on the **Accounts** page, under **CIC sign-up code**.

1. Press **Make a code** (the first time) and **Copy** it.
2. Share it, for example in your org's announcements channel, with the portal's address.

Each code shows "Code #N, made <date>, admitted N", and the history lists earlier codes. Since
the Accounts page records which code brought each user in, after a leak you can see who came in
with it.

- **Rotate** makes a new code; the old one stops working at once.
- **Revoke** ends it, with no new one.

Either stops **new sign-ups only**: nobody already known is affected.

![The CIC sign-up code panel with its history](../screenshots/cic-signup-code.png)

Limits that slow down a leaked code: 10 wrong codes per address in 10 minutes, a number of new
accounts per address an hour (`CIC_SIGNUPS_PER_HOUR`, 50 by default), and the account limit
(`CIC_MAX_ACCOUNTS`, 1000 by default).

## After a kick

When you kick someone from an event (see [Events and units](Events-and-units.md#remove-and-kick)),
the event page shows **After the kick**: "<handle> was kicked. They may still know a code that let
them in; rotate it so it stops working. Nothing rotates by itself."

![The After the kick panel on the event page](../screenshots/after-kick.png)

It offers to rotate the codes the kicked member may know: the CIC sign-up code (for an admin), and
the event's own code when the event is unlisted. Press the ones you want, then share the new codes
with the people who should still have them.

## Events

Only admins create and delete events (scheduled or always on), edit their details and
publishing, set or replace the admiral, set repeats and save templates. Everything else in an
event the admiral can do too. See [Events and units](Events-and-units.md).

## Templates

**Templates** lists the events saved as templates (see
[Events and units](Events-and-units.md#templates)): each with its length, publishing, how many
units it has, whether it kept members, and who saved it when.

- **New event from template:** choose the template and when it starts, then press **Create as
  draft**. Everything else comes from the template. Members are added only if the template kept
  them; codes and bans never carry over.
- **Rename** changes the template's name, which new events made from it take.
- **Delete** removes the template. Events already made from it stay.

Templates are kept in `templates.json` and are in every backup. Deleting an account takes it out
of every template too.

## The server page

**Server** shows the relay's identity (the key and fingerprint connection codes carry, and the
host and port), and **Back up now**, which writes a backup file to the backup folder. See
[Hosting and deployment](Hosting-and-deployment.md#data-and-backups).

![The Server page with the relay's identity and Back up now](../screenshots/server-page.png)

## Your own account

Admins have the same **Account** page as everyone: handle, time display, password, the Hardpoint
panel, **Sign out everywhere** and **Delete my account**. See [Members](Members.md#your-account).
