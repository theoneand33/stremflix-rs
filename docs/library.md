# Addons, search and library

[Back to README](../README.md)

## Addons and search

**Addons → Store** combines Official, Community and other addon catalogs from installed Stremio providers such as Cinemeta, which a new profile comes with. To add a directory, open **Installed** and paste its manifest URL or import your addons from Stremio. Search by name, description, ID or host and filter by capability. Check the host before installing. Refresh reloads the catalogs if a provider is unavailable.

**Addons → Installed** lets you configure, update, remove and reorder addons. The up and down arrows change the priority used by the stream list and Home rows. The All/Movies/Series switch orders metadata, streams, and subtitles per type; catalog rows and search keep the global order. Each addon shows whether it is reachable, timed out, or unreachable. Details shows an addon's id, types, resources, and catalogs. By default, streams are grouped by addon. `externalUrl` streams open in the browser; `ytId` streams play through yt-dlp, as do the trailer buttons on a title's detail page (from `trailerStreams` or legacy `trailers`).

A new profile opens on Home with Cinemeta's catalogs. Cinemeta has no streams, so install an addon that does to play its titles. Existing profiles are left as they are, and Cinemeta doesn't come back once removed. If there are no catalogs, use Get addons there or Addons in the profile menu to install one. You can also drop a video or paste a video path on the welcome screen or in Library → Local files.

The header shows Home, Discover and Library. Discover keeps the same name at every window size. Choose the type (Movies, Series or another available type) above the catalog. Pick a catalog and filters in the rows above the posters. Addons and Settings are in the profile menu (the round avatar at the right). Settings → Appearance → Customize navigation hides Discover, Library, or the Library page's Calendar. The search button, `/` or Ctrl+F (both can be changed in Settings) opens the search palette, which lists recent searches. As you type, it suggests titles from loaded Home catalogs and sends your query to searchable addons after a short pause. Closer matches come first, with catalog position and appearances across catalogs used to estimate popularity. Click a suggestion or select it with the arrow keys and press Enter to open the title. Press Enter without a selection to open a results page with one row for each catalog that supports the `search` extra. Rows fill in as addons reply. Esc closes the palette. The header’s Back button, Esc and the mouse’s back button retrace one step at a time, from episode streams to the episode list, then to the previous title, search results or browsing tab. Errors and notices show as cards in the bottom-right corner (top right, under the top bar, during playback).

## Library and Home rows

Right-click a title's card to choose a source, mark it watched or unwatched, save or remove it, or change its membership in existing folders. For a series, Choose source opens the episode list.

Settings → Customize Home offers three Library options, all off by default.

- **Show a menu button on posters** adds a three-dot button that opens the same menu.
- **Show unwatched filter and episode counts in Library** adds an Unwatched filter to Saved titles. Badges show how many episodes remain out of the total listed by the addon. Series without an episode list stay visible without a badge.
- **Show storage usage in Library downloads** adds **Check storage usage** to Library → Downloads. Press it to measure completed movies, episodes, other downloads and partial files on disk. Press again to refresh the snapshot.

Library separates Saved titles, Calendar, Downloads and Local files. Saved titles and Local files have independent filters. Back from a title returns to the page you opened it from.

Saved titles shows folders first, followed by posters. Existing lists become top-level folders. Open a folder to create another inside it, and use the breadcrumbs to return to any parent. Enter a name and choose **New folder** or **Rename**. Deleting a folder requires confirmation and removes its subfolders too. All titles stay saved.

Drag a folder onto another folder to move it there with all its titles and subfolders. Drop it on a breadcrumb to move it up, or on **All saved** to return it to the top level. A matching folder name at the destination blocks the move.

Drag a saved title onto another title to create **New folder** in the current view, or onto a folder to add it there. Dragging a selected title carries the whole selection, including hidden titles. Dropping onto another selected title does nothing. Titles keep their existing folder memberships. The card you drag follows the pointer at half size, with a count when it carries several titles. Press **Esc** to cancel a drag.

Choose **Select** to pick titles, or **Select all** for every title shown. Changing filters keeps hidden selections and shows their count. Enter a name and choose **New folder from selection** to copy those titles into a folder. **Merge into group** collapses two or more selected titles behind a single card in the current view. Deleting the group reveals them again.

**Add to folder** on a title or selection opens a picker. Use › to browse inside a folder, check or uncheck a destination to change membership, or create a folder there with the selected titles. **Remove from folder** keeps titles saved. **Remove from library** removes them everywhere after confirmation. **Done** leaves selection.

Sorting, type and title filters apply to the open folder’s titles. **Surprise me** opens a random title from those shown.

Settings → Customize Home moves, hides, and renames the catalog rows on Home for the current profile. Saving an empty name, or Reset, restores the original title.

On a title page, **Pin to Home** adds the title to the Pinned row. **Unpin from Home** removes it. **Copy title** copies the name, including the season, episode number and episode title when an episode is selected.

Settings → Customize Home also controls watched and recently viewed titles. **Show recently viewed titles** remembers the last 20 title pages opened while enabled, newest first. **Hide watched titles on Home and Discover** filters the banner, personal rows and catalogs and hides Watch It Again. Continue Watching, search and the Library stay available. A series stays visible until every episode in its known episode list is marked watched. An imported episode count alone cannot establish completion.
