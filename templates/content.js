"use strict";

const ink = ["black", "red", "yellow", "blue", "green"];
const alignment = ["left", "center", "right"];
const templates = {
  1: [["text", "Text", "textarea"]],
  2: [["title", "Title"], ["body", "Body", "textarea"], ["footer", "Footer", "text", true]],
  3: [
    ["ssid", "Network name"], ["passphrase", "Guest password"],
    ["heading", "Heading", "text", true], ["network_label", "Network label", "text", true],
    ["password_label", "Password label", "text", true], ["scan_instruction", "Scan instruction", "text", true],
    ["show_logo", "Show logo", "checkbox"], ["heading_color", "Heading colour", ink, true],
    ["label_color", "Label colour", ink, true], ["scan_color", "Scan instruction colour", ink, true],
    ["heading_align", "Heading alignment", alignment, true],
  ],
  4: [["body", "Body", "textarea"], ["qr_text", "QR text", "textarea"]],
  5: [["title", "Title"]],
};

async function api(url, options = {}) {
  const response = await fetch(url, options);
  if (!response.ok) {
    if (response.status === 412) {
      throw new Error("Someone saved a newer version. Reopen this content before saving again.");
    }
    const error = await response.json().catch(() => null);
    throw new Error(error?.error ?? (response.status === 413 ? "Content exceeds the size limit." : "Request failed."));
  }
  return response;
}

function write(form, method, value, etag) {
  const headers = {"Content-Type": "application/json", "X-CSRF-Token": form.elements.csrf.value};
  // A compressing proxy such as nginx with gzip weakens the ETag. The tag still names the exact version, so send it
  // back strong: Politburo compares If-Match strongly and would otherwise refuse every save.
  if (etag) headers["If-Match"] = etag.replace(/^W\//, "");
  return {method, headers, body: JSON.stringify(value)};
}

function field(title, type, value) {
  const label = document.createElement("label");
  label.textContent = title;
  const control = document.createElement(Array.isArray(type) ? "select" : type === "textarea" ? "textarea" : "input");
  if (Array.isArray(type)) {
    control.add(new Option("Template default", ""));
    for (const option of type) control.add(new Option(option, option));
  } else if (type !== "textarea") {
    control.type = type;
  }
  if (type === "checkbox") {
    label.className = "check";
    label.prepend(control);
    control.checked = value === true;
  } else {
    label.append(control);
    control.value = value ?? "";
  }
  return [label, control];
}

function pairsEditor(container, initial, limit) {
  const list = document.createElement("div");
  list.className = "stack";
  const add = document.createElement("button");
  add.type = "button";
  add.textContent = "Add information row";
  const pairs = new Map();

  function append([key, value]) {
    const row = document.createElement("div");
    row.className = "fields";
    const [label, left] = field("Label", "text", key);
    const [description, right] = field("Value", "text", value);
    const actions = document.createElement("div");
    actions.className = "actions";
    const remove = document.createElement("button");
    remove.type = "button";
    remove.textContent = "Remove row";
    remove.addEventListener("click", () => {
      pairs.delete(row);
      row.remove();
      add.disabled = false;
      add.focus();
    });
    actions.append(remove);
    row.append(label, description, actions);
    list.append(row);
    pairs.set(row, [left, right]);
    add.disabled = pairs.size >= limit;
    return left;
  }

  for (const pair of initial) append(pair);
  add.addEventListener("click", () => append(["", ""]).focus());
  const actions = document.createElement("div");
  actions.className = "actions";
  actions.append(add);
  container.append(list, actions);
  return () => Array.from(pairs.values(), pair => pair.map(control => control.value));
}

function editor(form) {
  const container = form.querySelector("[data-template-fields]");
  const fields = form.querySelector("fieldset");
  const result = form.querySelector("[data-result]");
  const preview = form.querySelector("[data-preview]");
  const image = document.querySelector("[data-preview-image]");
  const note = document.querySelector("[data-preview-note]");
  const selector = form.elements.template;
  const drafts = new Map();
  let selected, readFields, etag, imageUrl;
  const id = form.dataset.id;
  const resource = id ? "/api/v1/content/" + encodeURIComponent(id) : "/api/v1/content";

  function switchTemplate(next, initial = {}) {
    if (readFields) drafts.set(selected, readFields());
    selected = next;
    const values = drafts.get(next) ?? initial;
    container.replaceChildren();
    const controls = (templates[next] ?? []).map(([name, title, type = "text", optional]) => {
      const [label, control] = field(title, type, values[name]);
      container.append(label);
      return {name, type, optional, control};
    });
    const readPairs = next === "5"
      ? pairsEditor(container, values.pairs ?? [], Number(form.dataset.maxPairs))
      : null;
    readFields = () => {
      const output = {};
      for (const {name, type, optional, control} of controls) {
        const value = type === "checkbox" ? control.checked : control.value;
        if (!optional || value !== "" || values[name] === "") output[name] = value;
      }
      if (readPairs) output.pairs = readPairs();
      return output;
    };
    clearPreview();
    preview.disabled = next === "remove_override";
  }

  function clearPreview() {
    if (imageUrl) URL.revokeObjectURL(imageUrl);
    imageUrl = undefined;
    image.removeAttribute("src");
    image.hidden = true;
    note.hidden = false;
    note.textContent = selected === "remove_override"
      ? "Remove override has no standalone preview." : "Preview the current draft before saving.";
  }

  function submission() {
    const name = form.elements.name.value;
    if (!templates[selected]) return {name, operation: selected};
    const values = readFields();
    const extendedWifi = selected === "3" && ["heading_color", "label_color", "scan_color", "heading_align"]
      .some(key => key in values);
    return {name, operation: "set", template_id: Number(selected), template_revision: extendedWifi ? 2 : 1, values};
  }

  async function run(action) {
    if (!form.reportValidity()) return;
    fields.disabled = true;
    result.textContent = "";
    try {
      await action();
    } catch (error) {
      result.textContent = error.message;
    } finally {
      fields.disabled = false;
    }
  }

  selector.addEventListener("change", () => switchTemplate(selector.value));
  form.addEventListener("input", clearPreview);
  container.addEventListener("click", event => {
    if (event.target instanceof HTMLButtonElement) clearPreview();
  });
  form.addEventListener("submit", event => {
    event.preventDefault();
    run(async () => {
      const response = await api(resource, write(form, id ? "PUT" : "POST", submission(), etag));
      const saved = await response.json();
      if (!id) {
        location.assign("/content/" + saved.id);
      } else {
        etag = response.headers.get("ETag");
        result.textContent = "Content saved.";
      }
    });
  });
  preview.addEventListener("click", () => run(async () => {
    const response = await api("/api/v1/content/preview.png", write(form, "POST", submission()));
    clearPreview();
    imageUrl = URL.createObjectURL(await response.blob());
    image.src = imageUrl;
    image.hidden = false;
    note.hidden = true;
  }));

  async function load() {
    if (id) {
      const response = await api(resource);
      const current = await response.json();
      etag = response.headers.get("ETag");
      form.elements.name.value = current.name;
      selector.value = current.operation === "set" ? String(current.template_id) : current.operation;
      switchTemplate(selector.value, current.values);
    } else {
      switchTemplate(selector.value);
    }
    fields.disabled = false;
  }
  load().catch(error => { result.textContent = error.message; });
}

const contentForm = document.querySelector("[data-content-editor]");
if (contentForm) editor(contentForm);

const assignment = document.querySelector("[data-content-assignment]");
if (assignment) {
  const fields = assignment.querySelector("fieldset");
  const result = assignment.querySelector("[data-result]");
  fields.disabled = false;
  assignment.addEventListener("submit", async event => {
    event.preventDefault();
    const content_id = Number(assignment.elements.content_id.value);
    result.textContent = "";
    fields.disabled = true;
    try {
      const resource = "/api/v1/relays/" + encodeURIComponent(assignment.dataset.relay) + "/default";
      await api(resource, write(assignment, "PUT", {content_id}));
      location.reload();
    } catch (error) {
      result.textContent = error.message;
      fields.disabled = false;
    }
  });
}

for (const time of document.querySelectorAll("time[data-utc-ms]")) {
  const date = new Date(Number(time.dataset.utcMs));
  if (Number.isFinite(date.getTime())) {
    time.dateTime = date.toISOString();
    // Whole seconds; in status tables the date and the time go on separate lines to keep columns narrow.
    const [day, clock] = date.toISOString().slice(0, 19).split("T");
    if (time.closest(".status-table")) {
      time.replaceChildren(day, document.createElement("br"), `${clock} UTC`);
    } else {
      time.textContent = `${day} ${clock} UTC`;
    }
  }
}

const policyForm = document.querySelector("[data-policy-form]");
if (policyForm) {
  const notice = policyForm.querySelector("#policy-error");
  const message = notice.querySelector("[data-policy-error]");
  const link = notice.querySelector("[data-policy-field-link]");
  const submit = policyForm.querySelector("button[type=submit]");
  policyForm.addEventListener("submit", async event => {
    event.preventDefault();
    const previous = policyForm.querySelector('[aria-errormessage="policy-error"]');
    previous?.removeAttribute("aria-invalid");
    previous?.removeAttribute("aria-errormessage");
    notice.hidden = true;
    link.hidden = true;
    submit.disabled = true;
    try {
      const response = await fetch(policyForm.action, {
        method: "POST",
        headers: {Accept: "application/json"},
        body: new URLSearchParams(new FormData(policyForm)),
      });
      if (response.ok && response.redirected) {
        location.assign(response.url);
        return;
      }
      const issue = await response.json().catch(() => null);
      const invalid = policyForm.elements.namedItem(issue?.field ?? "");
      if (invalid instanceof HTMLElement) {
        invalid.setAttribute("aria-invalid", "true");
        invalid.setAttribute("aria-errormessage", notice.id);
        link.href = "#" + invalid.id;
        link.hidden = false;
      }
      message.textContent = issue?.error ?? "The save failed. Reload the page and check the saved policy.";
    } catch {
      message.textContent = "The save failed. Reload the page and check the saved policy.";
    } finally {
      submit.disabled = false;
    }
    notice.hidden = false;
    notice.scrollIntoView({block: "nearest"});
  });
}

const nameWarning = document.querySelector("[data-hostname-warning]");
if (nameWarning) {
  const names = Array.from(document.querySelectorAll("[data-device-name]"));
  const updateWarning = () => { nameWarning.hidden = !names.some(field => /[._]/.test(field.value)); };
  for (const name of names) name.addEventListener("input", updateWarning);
}
