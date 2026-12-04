// Shared: items other people shared with this account, pending invitations,
// and what this account shares.

import { h, $, announce } from "./dom.js";
import { icon } from "./icons.js";
import { dateTime, when } from "./format.js";
import { toast, confirmAction, openMenu, errorText } from "./ui.js";
import { fileIcon } from "./preview.js";
import { accessDialog } from "./dialogs.js";

const ROLE_LABELS = { viewer: "Can view", editor: "Can edit", admin: "Can manage" };

/// Renders `#/shared` (`tab` "with-me") or `#/shared/by-me`.
export async function renderShared(app, tab) {
  app.shareRoles ??= new Map();
  const main = $("#main");
  const body = h("div", { class: "explorer-scroll shared-body" },
    h("div", { class: "loading-state" }, h("div", { class: "spinner" }), h("span", { text: "Loading…" })));
  const tabs = h("div", { class: "segmented shared-tabs", role: "group", "aria-label": "Show" },
    tabButton("with-me", "Shared with me"), tabButton("by-me", "Shared by me"));
  main.replaceChildren(
    h("div", { class: "view-header" },
      h("div", { class: "view-title" }, h("h1", { id: "page-title", tabIndex: -1, text: "Shared" })),
      h("div", { class: "view-tools" },
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": "Refresh", title: "Refresh", onclick: () => renderShared(app, tab) }, icon("refresh")))),
    h("div", { class: "toolbar" }, tabs),
    body);
  document.title = `Shared · ${app.instanceName}`;

  function tabButton(name, label) {
    return h("button", { type: "button", "aria-pressed": String(tab === name), text: label,
      onclick: () => app.navigate(name === "by-me" ? "#/shared/by-me" : "#/shared") });
  }

  try {
    if (tab === "by-me") {
      const { items } = await app.call("sharedByMe");
      body.replaceChildren(items.length
        ? table(items, item => ownRow(app, item))
        : empty("users", "Nothing shared yet", "Items you share with people or by link show up here. Open an item’s menu in My files and choose Share with people."));
    } else {
      const [{ invitations }, { items }] = await Promise.all([app.call("invitations"), app.call("sharedWithMe")]);
      for (const item of items) app.shareRoles.set(item.share, item.role ?? "viewer");
      const parts = [];
      if (invitations.length) {
        parts.push(h("section", { class: "invitations", "aria-label": "Invitations" },
          h("h2", { class: "section-label", text: invitations.length === 1 ? "1 invitation" : `${invitations.length} invitations` }),
          ...invitations.map(invitation => invitationRow(app, invitation))));
      }
      if (items.length) parts.push(table(items, item => memberRow(app, item)));
      else if (!invitations.length) parts.push(empty("users", "Nothing shared with you", "When someone on this instance shares a file or folder with you, it shows up here."));
      body.replaceChildren(...parts);
    }
  } catch (error) {
    const retry = h("button", { type: "button", class: "btn secondary", text: "Try again", onclick: () => renderShared(app, tab) });
    const state = empty("alert", "Could not load shared items", errorText(error));
    state.append(retry);
    body.replaceChildren(state);
  }
}

function empty(name, title, text) {
  return h("div", { class: "empty-state" },
    h("div", { class: "empty-art", "aria-hidden": "true" }, icon(name, { size: 32 })),
    h("h2", { text: title }), h("p", { text }));
}

function table(items, row) {
  return h("table", { class: "file-table shared-table" },
    h("thead", {}, h("tr", {},
      h("th", { scope: "col", class: "col-name", text: "Name" }),
      h("th", { scope: "col", class: "col-who", text: "Access" }),
      h("th", { scope: "col", class: "col-modified", text: "Shared" }),
      h("th", { scope: "col", class: "col-actions" }, h("span", { class: "sr-only", text: "Actions" })))),
    h("tbody", {}, ...items.map(row)));
}

function nameCell(item) {
  const name = item.name ?? "Encrypted item";
  return h("td", {}, h("div", { class: "name-cell" },
    fileIcon(item, 18),
    h("div", { class: "name-stack" }, h("span", { class: "name-text", text: name, title: name }))));
}

function open(app, item) {
  app.navigate(`#/shared/${encodeURIComponent(item.share)}`);
}

function memberRow(app, item) {
  const menu = event => {
    event.stopPropagation();
    openMenu(event.currentTarget, [
      { label: item.folder ? "Open" : "Open file", icon: item.folder ? "folder" : "eye", run: () => open(app, item) },
      "-",
      { label: "Leave", icon: "logout", danger: true, disabled: !item.membership, run: () => leave(app, item) },
    ], { label: `Actions for ${item.name}` });
  };
  return h("tr", { class: "file-row", tabIndex: 0, onclick: () => open(app, item), onkeydown: event => { if (event.key === "Enter") open(app, item); } },
    nameCell(item),
    h("td", { class: "col-who" }, h("div", { class: "cell-stack" },
      h("span", { text: ROLE_LABELS[item.role] ?? "Can view" }),
      h("small", { text: item.inviter ? `From ${item.inviter}` : "" }))),
    h("td", { class: "cell-modified", title: item.since ? dateTime(item.since) : "", text: item.since ? when(item.since) : "" }),
    h("td", { class: "row-actions" },
      h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Actions for ${item.name}`, onclick: menu }, icon("more"))));
}

function ownRow(app, item) {
  const target = { app, call: app.call, refresh: () => renderShared(app, "by-me") };
  const menu = event => {
    event.stopPropagation();
    openMenu(event.currentTarget, [
      { label: item.folder ? "Open" : "Open file", icon: item.folder ? "folder" : "eye", run: () => open(app, item) },
      "-",
      { label: "Manage access", icon: "users", run: () => accessDialog(target, item, { share: item.share }) },
    ], { label: `Actions for ${item.name}` });
  };
  return h("tr", { class: "file-row", tabIndex: 0, onclick: () => open(app, item), onkeydown: event => { if (event.key === "Enter") open(app, item); } },
    nameCell(item),
    h("td", { class: "col-who" }, h("span", { text: access(item) })),
    h("td", { class: "cell-modified", text: item.modified ? when(item.modified) : "" }),
    h("td", { class: "row-actions" },
      h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Actions for ${item.name}`, onclick: menu }, icon("more"))));
}

function invitationRow(app, invitation) {
  const name = invitation.name ?? (invitation.folder ? "A folder" : "A file");
  const act = async (command, message) => {
    try {
      await app.call(command, { id: invitation.id });
      toast(message, { kind: "success" });
      announce(message);
      await renderShared(app, "with-me");
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
  };
  return h("div", { class: "invitation" },
    fileIcon(invitation),
    h("div", { class: "person-main" },
      h("strong", { text: name }),
      h("small", { text: `${invitation.inviter} invited you · ${(ROLE_LABELS[invitation.role] ?? "Can view").toLowerCase()} · ${when(invitation.created)}` })),
    h("div", { class: "invitation-actions" },
      h("button", { type: "button", class: "btn secondary small", text: "Decline", onclick: () => act("invitationReject", "Invitation declined.") }),
      h("button", { type: "button", class: "btn primary small", text: "Accept", onclick: () => act("invitationAccept", `“${name}” is now in Shared with me.`) })));
}

async function leave(app, item) {
  const ok = await confirmAction({
    title: `Leave “${item.name}”?`,
    message: "You lose access until someone invites you again.",
    submit: "Leave",
  });
  if (!ok) return;
  try {
    await app.call("leaveShare", { share: item.share, membership: item.membership });
    toast("You left the shared item.", { kind: "success" });
    await renderShared(app, "with-me");
  } catch (error) {
    toast(errorText(error), { kind: "error" });
  }
}

/// Who can open a shared item: its people and whether it has a link.
function access(item) {
  const people = item.people == null ? null : item.people === 1 ? "1 person" : `${item.people} people`;
  if (item.link && item.people) return `${people} and link`;
  if (item.link) return "Anyone with the link";
  return people ?? "People";
}
