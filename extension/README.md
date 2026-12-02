# Gigaleads Share Chrome extension (launcher)

A toolbar button and shortcut (Alt+Shift+R) that opens the Gigaleads Share recorder in a small window.
Recording, upload and login all happen in the web app, so there's one recorder to maintain.

## Try it locally
1. `chrome://extensions` → enable Developer mode → **Load unpacked** → pick this folder.
2. It opens https://share.gigaleads.nl by default. For local development, set the address in the
   extension's Options (e.g. `http://app.localhost:3000`).

## Roll out to the team (Google Workspace)
1. Zip this folder and upload it in the Chrome Web Store developer dashboard.
   Under Visibility choose **Private** (your domain only; domain publishing must be enabled by
   an admin under Devices → Chrome → Apps & extensions → Users & browsers → Additional settings).
2. Admin console → Devices → Chrome → Apps & extensions → Users & browsers → add the extension
   by ID → **Force install**.
3. In the same place, under the extension's **Policy for extensions**, paste:
   ```json
   { "appUrl": { "Value": "https://share.gigaleads.nl" } }
   ```
   Everyone gets the extension pre-configured, with nothing to set up.
