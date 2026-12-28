# From a shoot to your phone

View and edit a whole shoot in the phone app, and go on with the same edits on your computer.

The phone does not open RAW files. It edits a **smart preview**: a small copy of each photo (1 to
3 MB) that Rohditor saves next to the RAW as a `.rohsmart` file.

![The right-click menu of a folder with Write Smart Previews](../images/phone.png)

## How to use it

1. Copy the shoot into a folder that your OneDrive app keeps in the cloud.
2. Open the folder in Rohditor and [reject](ratings-labels-flags.md) the photos you don't want.
3. Right-click the folder under **Files** and choose **Write Smart Previews**. Subfolders are
   included. The status bar shows the progress, and at the end what was done.
4. Wait until your OneDrive app has uploaded the new files.
5. In the phone app, sign in to OneDrive and choose the folder with the photos.

## What is uploaded

Your sync app uploads **everything** in the folder, also the RAW files and the rejected photos.

The phone app needs OneDrive. Between computers, any sync app will do.

## Tips

- Rejected photos get no smart preview, and the phone app does not show them.
- To share several photos from the phone, hold one, tap the others, then tap the share button.
- The cross in the status bar cancels. Choose **Write Smart Previews** again to go on where it
  stopped: photos that are up to date are skipped.
- Point at the result in the status bar to see which photos failed, and why.
- The phone app shows the photos directly in the folder you choose, not those in its subfolders.
- Turn on **Write smart previews** in the [settings](../reference/settings.md) to keep the photos you
  open and edit up to date. Without it, do step 3 again after a change such as noise reduction.
- On the command line: `rohditor-cli smart-preview --recursive FOLDER`.
