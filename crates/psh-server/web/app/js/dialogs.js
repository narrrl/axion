// Dialogs for one item: its public link and its version history.

import { h } from "./dom.js";
import { icon } from "./icons.js";
import { bytes, dateTime } from "./format.js";
import { modal, toast, errorText, confirmAction } from "./ui.js";
import { chooseDestination, save } from "./worker-client.js";

async function copy(text, input) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Link copied.", { kind: "success" });
  } catch {
    input.select();
    toast("Press Ctrl+C or ⌘C to copy the selected link.");
  }
}

/// Shows, creates or removes the public link of `item`, with an extra
/// password and an expiry date.
export async function linkDialog(explorer, item) {
  const call = explorer.call;
  let link;
  try {
    link = await call("link", { id: item.id });
  } catch (error) {
    toast(errorText(error), { kind: "error" });
    return;
  }
  if (!link) {
    link = await modal({
      title: `Share “${item.name}”`,
      description: `Anyone with the link can view and download ${item.folder ? "this folder and everything in it" : "this file"} without an account. The link carries its own password after the #, which never reaches the server.`,
      submit: "Create link",
      content: [h("div", { class: "banner info" }, icon("lock"), h("span", { text: "Contents are decrypted in the visitor’s browser." }))],
      action: () => call("linkCreate", { id: item.id }),
    });
    if (!link) return;
    await explorer.refresh();
  }
  const input = h("input", { type: "text", readOnly: true, value: link.url, "aria-label": "Public link" });
  const facts = h("p", { class: "muted small" });
  const describe = () => {
    const parts = [
      link.created ? `Created ${dateTime(link.created)}` : null,
      link.expires ? `expires ${dateTime(link.expires)}` : "never expires",
      link.customPassword ? "needs an extra password" : null,
      link.editor ? "visitors can add files" : null,
      typeof link.views === "number" ? `opened ${link.views} ${link.views === 1 ? "time" : "times"}` : null,
    ].filter(Boolean).join(" · ");
    facts.textContent = parts.charAt(0).toUpperCase() + parts.slice(1);
  };
  describe();

  // Extra password: kept unless changed.
  const passwordOn = h("input", { type: "checkbox", checked: link.customPassword });
  const password = h("input", { type: "password", autocomplete: "new-password", maxLength: 50,
    placeholder: link.customPassword ? "Unchanged" : "At least 8 characters", hidden: !link.customPassword });
  passwordOn.onchange = () => { password.hidden = !passwordOn.checked; if (passwordOn.checked) password.focus(); };
  // Expiry.
  const expiryOn = h("input", { type: "checkbox", checked: Boolean(link.expires) });
  const expiry = h("input", { type: "date", hidden: !link.expires, min: isoDate(Date.now() / 1000 + 86_400),
    value: link.expires ? isoDate(link.expires) : isoDate(Date.now() / 1000 + 7 * 86_400) });
  expiryOn.onchange = () => { expiry.hidden = !expiryOn.checked; };
  // Editor links let visitors upload, add folders and rename (folders only).
  const editorOn = h("input", { type: "checkbox", checked: Boolean(link.editor) });
  const saveButton = h("button", { type: "button", class: "btn secondary small", text: "Save settings" });
  const settingsError = h("p", { class: "form-error", role: "alert", hidden: true });
  saveButton.onclick = async () => {
    const changes = {};
    if (!passwordOn.checked) { if (link.customPassword) changes.password = null; }
    else if (password.value) {
      if (password.value.length < 8) return fail("Use an extra password of at least 8 characters.");
      changes.password = password.value;
    } else if (!link.customPassword) return fail("Enter the extra password.");
    if (!expiryOn.checked) { if (link.expires) changes.expires = null; }
    else {
      const end = new Date(`${expiry.value}T23:59:59`).getTime() / 1000;
      if (!Number.isFinite(end) || end <= Date.now() / 1000) return fail("Choose a date after today.");
      if (end !== link.expires) changes.expires = Math.floor(end);
    }
    if (item.folder && editorOn.checked !== Boolean(link.editor)) changes.editor = editorOn.checked;
    if (!Object.keys(changes).length) { toast("Nothing to change."); return; }
    saveButton.classList.add("loading");
    saveButton.disabled = true;
    try {
      link = await call("linkUpdate", { id: item.id, ...changes });
      password.value = "";
      password.placeholder = link.customPassword ? "Unchanged" : "At least 8 characters";
      settingsError.hidden = true;
      describe();
      toast(changes.password ? "Link settings saved. Send the extra password separately from the link." : "Link settings saved.", { kind: "success" });
    } catch (error) {
      fail(errorText(error));
    } finally {
      saveButton.classList.remove("loading");
      saveButton.disabled = false;
    }
  };
  function fail(message) {
    settingsError.textContent = message;
    settingsError.hidden = false;
  }

  let removed = false;
  await modal({
    title: `Share “${item.name}”`,
    description: "Anyone with this link can view and download without an account.",
    cancel: null,
    submit: "Done",
    content: [
      h("div", { class: "link-box" }, input,
        h("button", { type: "button", class: "btn primary", onclick: () => copy(link.url, input) }, icon("copy"), h("span", { text: "Copy" }))),
      facts,
      h("div", { class: "link-settings" },
        h("label", { class: "check" }, passwordOn, h("span", {}, h("strong", { text: "Require an extra password" }),
          h("small", { text: "Visitors type it after opening the link. It is not part of the link." }))),
        password,
        h("label", { class: "check" }, expiryOn, h("span", {}, h("strong", { text: "Stop working after a date" }),
          h("small", { text: "The link stops working at the end of that day." }))),
        expiry,
        item.folder ? h("label", { class: "check" }, editorOn, h("span", {}, h("strong", { text: "Let visitors add files" }),
          h("small", { text: "Anyone with the link can upload, create folders and rename here. Their files count toward your storage." }))) : null,
        settingsError,
        h("div", {}, saveButton)),
      h("div", { class: "option-row" },
        h("div", {}, h("strong", { text: "Stop sharing" }), h("small", { text: "The link stops working for everyone." })),
        h("button", {
          type: "button", class: "btn danger-text", text: "Remove link",
          onclick: async event => {
            const dialog = event.currentTarget.closest("dialog");
            try {
              await call("linkDelete", { id: item.id });
              removed = true;
              dialog.close();
            } catch (error) {
              toast(errorText(error), { kind: "error" });
            }
          },
        })),
    ],
    initialFocus: form => form.querySelector(".link-box .btn"),
  });
  if (removed) {
    toast("Link removed.", { kind: "success" });
    await explorer.refresh();
  }
}

function isoDate(seconds) {
  const date = new Date(seconds * 1000);
  const pad = value => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

const ROLES = [["viewer", "Viewer", "Can view and download"], ["editor", "Editor", "Can also add, rename and delete"]];
const ROLE_LABELS = { viewer: "Viewer", editor: "Editor", admin: "Admin" };

/// Who `item` is shared with: invite people on this instance, change their
/// role or remove them. `options.share` names the share when the item is
/// not in the current listing (Shared by me); `options.call` overrides the
/// worker call.
export async function accessDialog(explorer, item, { share, call = explorer.call } = {}) {
  const target = { id: item.id, ...(share ? { share } : {}) };
  const people = h("ul", { class: "people", "aria-label": "People with access" });
  const status = h("p", { class: "muted small", role: "status", text: "Loading…" });
  const editors = h("input", { type: "checkbox" });
  const editorsRow = h("label", { class: "check", hidden: true }, editors,
    h("span", {}, h("strong", { text: "Editors can share" }), h("small", { text: "Editors may invite others and manage the public link." })));
  let changed = false;

  async function load() {
    try {
      const access = await call("members", target);
      if (access.share) target.share = access.share;
      editors.checked = access.editorsCanShare;
      editorsRow.hidden = !access.members.length && !access.invitations.length;
      const rows = [
        ...access.members.map(member => person(member, "member")),
        ...access.invitations.map(invitation => person(invitation, "invitation")),
      ];
      people.replaceChildren(...rows);
      status.textContent = rows.length ? "" : "Only you have access.";
      status.hidden = rows.length > 0;
      // Nothing to stop until someone has access or a link exists.
      stopRow.hidden = !rows.length && !item.link;
    } catch (error) {
      status.textContent = errorText(error);
      status.hidden = false;
    }
  }

  function person(row, kind) {
    const select = h("select", { "aria-label": `Role of ${row.email}` },
      ...ROLES.map(([value, label]) => h("option", { value, text: label, selected: row.role === value })),
      row.role === "admin" ? h("option", { value: "admin", text: "Admin", selected: true }) : null);
    select.onchange = () => change({ kind, target: row.id, role: select.value }, `${row.email} is now ${ROLE_LABELS[select.value].toLowerCase()}.`);
    return h("li", { class: "person" },
      h("span", { class: "avatar small", "aria-hidden": "true", text: (row.email ?? "?").charAt(0).toUpperCase() }),
      h("div", { class: "person-main" },
        h("strong", { text: row.email }),
        h("small", { text: kind === "invitation" ? `Invited ${dateTime(row.created)} · waiting for them to accept` : `Since ${dateTime(row.created)}` })),
      select,
      h("button", { type: "button", class: "btn icon-only ghost", "aria-label": kind === "invitation" ? `Withdraw invitation to ${row.email}` : `Remove ${row.email}`,
        onclick: () => change({ kind, target: row.id }, kind === "invitation" ? "Invitation withdrawn." : `${row.email} no longer has access.`) }, icon("x")));
  }

  async function change(details, message) {
    try {
      await call("memberChange", { ...target, ...details });
      changed = true;
      toast(message, { kind: "success" });
    } catch (error) {
      toast(errorText(error), { kind: "error" });
    }
    await load();
  }

  editors.onchange = async () => {
    try {
      await call("editorsCanShare", { ...target, value: editors.checked });
      toast(editors.checked ? "Editors can now share." : "Only you can share now.", { kind: "success" });
    } catch (error) {
      editors.checked = !editors.checked;
      toast(errorText(error), { kind: "error" });
    }
  };

  const emails = h("input", { type: "text", autocomplete: "off", spellcheck: false, placeholder: "name@example.com, …", "aria-label": "Email addresses" });
  const role = h("select", { "aria-label": "Role" }, ...ROLES.map(([value, label, hint]) => h("option", { value, text: label, title: hint })));
  const inviteButton = h("button", { type: "button", class: "btn primary", text: "Invite" });
  const inviteError = h("p", { class: "form-error", role: "alert", hidden: true });
  // Not a nested form: Enter in the address field invites instead of
  // closing the dialog.
  emails.addEventListener("keydown", event => {
    if (event.key === "Enter") { event.preventDefault(); inviteButton.click(); }
  });
  inviteButton.onclick = async () => {
    const list = emails.value.split(/[\s,;]+/).map(email => email.trim()).filter(Boolean);
    if (!list.length) { emails.focus(); return; }
    inviteButton.classList.add("loading");
    inviteButton.disabled = true;
    inviteError.hidden = true;
    try {
      const result = await call("invite", { ...target, emails: list, role: role.value });
      emails.value = "";
      changed = true;
      const skipped = result.skipped.length ? ` ${result.skipped.join(", ")} already ${result.skipped.length === 1 ? "has" : "have"} access.` : "";
      toast(`${result.invited ? `Invited ${result.invited === 1 ? "1 person" : `${result.invited} people`}.` : "Nobody new to invite."}${skipped}`, { kind: result.invited ? "success" : "info" });
      await load();
    } catch (error) {
      inviteError.textContent = errorText(error);
      inviteError.hidden = false;
    } finally {
      inviteButton.classList.remove("loading");
      inviteButton.disabled = false;
    }
  };
  const invite = h("div", { class: "invite-row" }, emails, role, inviteButton);

  let stopped = false;
  const stopRow = h("div", { class: "option-row", hidden: true },
    h("div", {}, h("strong", { text: "Stop sharing" }), h("small", { text: "Removes everyone, pending invitations and the public link." })),
        h("button", { type: "button", class: "btn danger-text", text: "Stop sharing", onclick: async event => {
          const dialog = event.currentTarget.closest("dialog");
          const ok = await confirmAction({ title: "Stop sharing?", message: "Everyone loses access at once, including people with the public link.", submit: "Stop sharing" });
          if (!ok) return;
          try {
            await call("unshare", target);
            stopped = true;
            dialog.close();
          } catch (error) { toast(errorText(error), { kind: "error" }); }
        } }));
  load();
  await modal({
    title: `Share “${item.name}” with people`,
    description: "Invite people with an account on this instance. They find the item under Shared with me once they accept. Keys are encrypted to them; the server never sees the contents.",
    cancel: null, submit: "Done", size: "wide",
    content: [
      invite, inviteError,
      h("h3", { class: "section-label", text: "People with access" }),
      status, people, editorsRow,
      stopRow,
    ],
    initialFocus: () => emails,
  });
  if (stopped) toast("Sharing stopped.", { kind: "success" });
  if (stopped || changed) await explorer.refresh?.();
}

/// Lists the file's versions with download, restore and delete.
export async function versionsDialog(explorer, item) {
  const call = explorer.call;
  const list = h("ul", { class: "version-list" });
  const status = h("p", { class: "muted small", text: "Loading versions…" });
  let changed = false;
  async function load() {
    try {
      const { revisions } = await call("revisions", { id: item.id });
      status.textContent = revisions.length === 1 ? "This file has one version." : `${revisions.length} versions. Uploading a file with the same name adds a version.`;
      list.replaceChildren(...revisions.map(revision => h("li", { class: "version" },
        icon(revision.active ? "check" : "history"),
        h("div", { class: "version-main" },
          h("span", {}, dateTime(revision.created), revision.active ? h("span", { class: "badge", text: "Current" }) : null),
          h("span", { text: [bytes(revision.size), revision.author].filter(Boolean).join(" · ") })),
        h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Download version from ${dateTime(revision.created)}`,
          onclick: () => {
            const destination = chooseDestination(item.name);
            explorer.app.transfers.add({
              name: item.name, size: revision.size, kind: "download", item,
              run: (signal, onProgress) => save(call, "download", { id: item.id, revision: revision.id }, destination, { signal, onProgress }),
            });
          } }, icon("download")),
        revision.active ? null : h("button", { type: "button", class: "btn small secondary", text: "Restore",
          onclick: async () => {
            try {
              await call("revisionRestore", { id: item.id, revision: revision.id });
              changed = true;
              toast("Version restored.", { kind: "success" });
              await explorer.refresh();
              await load();
            } catch (error) { toast(errorText(error), { kind: "error" }); }
          } }),
        revision.active ? null : h("button", { type: "button", class: "btn icon-only ghost", "aria-label": `Delete version from ${dateTime(revision.created)}`,
          onclick: async () => {
            const ok = await confirmAction({ title: "Delete this version?", message: `The version from ${dateTime(revision.created)} will be deleted permanently.`, submit: "Delete version" });
            if (!ok) return;
            try {
              await call("revisionDelete", { id: item.id, revision: revision.id });
              changed = true;
              await load();
            } catch (error) { toast(errorText(error), { kind: "error" }); }
          } }, icon("trash")))));
    } catch (error) {
      status.textContent = errorText(error);
    }
  }
  load();
  await modal({ title: "Version history", description: item.name, size: "wide", cancel: null, submit: "Close", content: [status, list] });
  if (changed) explorer.app.refreshAccount();
}
