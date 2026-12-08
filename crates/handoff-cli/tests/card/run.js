// Runs the script of the handoff card without a browser (specification,
// section 12, acceptance test 31; section 10, Cards).
//
//   node run.js <card.html> <scenes.json>
//
// The card's script is taken out of the HTML file and run as it is, against
// the stand-in for a page below and a stand-in for the chat that holds the
// card. Nothing of the script is changed or left out. For each scene the
// stand-in chat plays its part of the MCP Apps bridge, presses the buttons
// the scene names, and what the page then holds is written to standard
// output as JSON. The Rust test that started this reads it and decides.
//
// The stand-in page has only what the card uses: elements with a class, a
// text, attributes, children and listeners. It has no parser of markup at
// all, so a text can only ever be a text in it. What a browser would parse
// as markup is a trap here: setting `innerHTML` or `outerHTML`, calling
// `insertAdjacentHTML`, `document.write` or `document.writeln`. A trap that
// is touched is reported, and the test fails. The script is run with code
// from strings turned off, so `eval` and `new Function` throw.
//
// What this proves and what it does not: it proves which elements the
// card's own script makes, with which attributes, and that every text it is
// given ends up as the text of an element. It does not prove how a browser
// lays the card out, and it is not a browser's parser. The card's HTML file
// around the script is checked by the Rust tests, which read it.

"use strict";

const fs = require("node:fs");
const vm = require("node:vm");

class Text {
  constructor(text) {
    this.text = text;
    this.parent = null;
  }
}

class Element {
  constructor(page, tag) {
    this.page = page;
    this.tagName = tag;
    this.children = [];
    this.attributes = {};
    this.listeners = {};
    this.parent = null;
    this.classes = "";
    const properties = {};
    this.style = {
      properties,
      setProperty(name, value) {
        properties[name] = String(value);
      },
    };
  }

  get className() {
    return this.classes;
  }
  set className(value) {
    this.classes = String(value);
  }

  get textContent() {
    return this.children
      .map((child) => (child instanceof Text ? child.text : child.textContent))
      .join("");
  }
  // In a browser this makes one text node of the string, whatever is in it.
  set textContent(value) {
    this.children.forEach((child) => (child.parent = null));
    this.children = [];
    const text = new Text(String(value));
    text.parent = this;
    this.children.push(text);
  }

  get firstChild() {
    return this.children[0] || null;
  }

  appendChild(child) {
    if (!(child instanceof Element)) {
      throw new TypeError("appendChild was given something that is no element");
    }
    if (child.parent) child.parent.removeChild(child);
    child.parent = this;
    this.children.push(child);
    return child;
  }

  removeChild(child) {
    const at = this.children.indexOf(child);
    if (at < 0) throw new Error("removeChild was given something that is no child");
    this.children.splice(at, 1);
    child.parent = null;
    return child;
  }

  setAttribute(name, value) {
    this.attributes[String(name)] = String(value);
    this.page.attributesSet.push([this.tagName, String(name), String(value)]);
  }
  getAttribute(name) {
    return Object.hasOwn(this.attributes, name) ? this.attributes[name] : null;
  }
  removeAttribute(name) {
    delete this.attributes[name];
  }

  addEventListener(type, listener) {
    (this.listeners[type] ||= []).push(listener);
  }

  focus() {
    this.page.focused = this.getAttribute("id");
  }

  getBoundingClientRect() {
    // No layout here: a size that grows with what the page holds.
    return { width: 320, height: 40 + 20 * this.page.count(this) };
  }

  // What a browser would parse as markup.
  get innerHTML() {
    this.page.traps.push("innerHTML read");
    return "";
  }
  set innerHTML(_value) {
    this.page.traps.push("innerHTML set");
  }
  get outerHTML() {
    this.page.traps.push("outerHTML read");
    return "";
  }
  set outerHTML(_value) {
    this.page.traps.push("outerHTML set");
  }
  insertAdjacentHTML() {
    this.page.traps.push("insertAdjacentHTML");
  }
  setHTMLUnsafe() {
    this.page.traps.push("setHTMLUnsafe");
  }
}

class Page {
  constructor() {
    this.created = [];
    this.attributesSet = [];
    this.traps = [];
    this.focused = null;
    this.documentElement = new Element(this, "html");
    const body = new Element(this, "body");
    this.root = new Element(this, "main");
    this.root.attributes.id = "card";
    this.root.classes = "card";
    this.documentElement.appendChild(body);
    body.appendChild(this.root);
    const page = this;
    this.document = {
      documentElement: this.documentElement,
      createElement(tag) {
        page.created.push(String(tag));
        return new Element(page, String(tag));
      },
      getElementById(id) {
        return page.find(page.documentElement, (node) => node.attributes.id === id);
      },
      write() {
        page.traps.push("document.write");
      },
      writeln() {
        page.traps.push("document.writeln");
      },
    };
  }

  find(node, wanted) {
    if (wanted(node)) return node;
    for (const child of node.children) {
      if (child instanceof Element) {
        const found = this.find(child, wanted);
        if (found) return found;
      }
    }
    return null;
  }

  all(node, wanted, into = []) {
    if (wanted(node)) into.push(node);
    for (const child of node.children) {
      if (child instanceof Element) this.all(child, wanted, into);
    }
    return into;
  }

  count(node) {
    return this.all(node, () => true).length;
  }

  // What the page holds, as plain data.
  picture(node = this.root) {
    return {
      tag: node.tagName,
      class: node.classes,
      attributes: { ...node.attributes },
      children: node.children.map((child) =>
        child instanceof Text ? child.text : this.picture(child),
      ),
    };
  }

  // Every text in the page, each as the one text it is.
  texts(node = this.root, into = []) {
    for (const child of node.children) {
      if (child instanceof Text) into.push(child.text);
      else this.texts(child, into);
    }
    return into;
  }
}

// The label of a button: its own text, without what stands in it only for
// a screen reader.
function label(button) {
  return button.children
    .filter((child) => child instanceof Text)
    .map((child) => child.text)
    .join("");
}

const settle = () => new Promise((done) => setImmediate(done));

async function play(script, scene) {
  const page = new Page();
  const posted = [];
  const errors = [];
  const timers = [];
  const listeners = [];
  const queues = new Map(Object.entries(scene.answers || {}).map(([key, value]) => [key, [...value]]));

  // What the stand-in chat answers a request of the card.
  const answerTo = (message) => {
    const { method, params } = message;
    if (method === "ui/initialize") {
      if (scene.initialize === false) return null;
      return {
        result: {
          protocolVersion: "2026-01-26",
          hostInfo: { name: "stand-in", version: "1" },
          hostCapabilities: {},
          hostContext: scene.hostContext || {},
        },
      };
    }
    const key = method === "tools/call" ? `tools/call:${params && params.name}` : method;
    const queue = queues.get(key);
    if (queue && queue.length) return queue.length > 1 ? queue.shift() : queue[0];
    if (method === "tools/call") return { error: { code: -32602, message: "tool not found" } };
    return { result: {} };
  };

  const deliver = (data, source) => {
    for (const listener of listeners) {
      try {
        listener({ data, source });
      } catch (error) {
        errors.push(String((error && error.stack) || error));
      }
    }
  };

  const chat = {
    postMessage(message, targetOrigin) {
      posted.push({ message: JSON.parse(JSON.stringify(message)), targetOrigin });
      if (message && message.id !== undefined && typeof message.method === "string") {
        const answer = answerTo(message);
        if (answer) setImmediate(() => deliver({ jsonrpc: "2.0", id: message.id, ...answer }, chat));
      }
    },
  };
  const stranger = { postMessage() {} };

  const window = {
    addEventListener(type, listener) {
      if (type === "message") listeners.push(listener);
    },
    setTimeout(callback, after) {
      timers.push({ callback, after });
      return timers.length;
    },
  };
  window.parent = scene.framed === false ? window : chat;

  const context = vm.createContext(
    { window, document: page.document },
    { codeGeneration: { strings: false, wasm: false } },
  );
  try {
    vm.runInContext(script, context, { filename: "card.html" });
  } catch (error) {
    errors.push(String((error && error.stack) || error));
  }
  await settle();
  await settle();

  const snapshots = {};
  for (const step of scene.steps || []) {
    if (step.notify) {
      const message = { jsonrpc: "2.0", method: step.notify, params: step.params };
      if (step.id !== undefined) message.id = step.id;
      deliver(message, step.from === "stranger" ? stranger : chat);
    } else if (step.click) {
      const buttons = page.all(page.root, (node) => node.tagName === "button" && label(node) === step.click);
      const button = buttons[step.index || 0];
      if (!button) {
        errors.push(`no button "${step.click}" #${step.index || 0}`);
      } else if (button.getAttribute("disabled") !== null) {
        errors.push(`the button "${step.click}" is disabled`);
      } else {
        for (const listener of button.listeners.click || []) {
          try {
            listener({ type: "click" });
          } catch (error) {
            errors.push(String((error && error.stack) || error));
          }
        }
      }
    } else if (step.timers) {
      for (const timer of timers.splice(0)) {
        try {
          timer.callback();
        } catch (error) {
          errors.push(String((error && error.stack) || error));
        }
      }
    } else if (step.snapshot) {
      snapshots[step.snapshot] = {
        picture: page.picture(),
        texts: page.texts(),
        buttons: page
          .all(page.root, (node) => node.tagName === "button")
          .map((node) => ({
            label: label(node),
            name: node.textContent,
            class: node.classes,
            disabled: node.getAttribute("disabled") !== null,
          })),
      };
    }
    // Let the card answer, and the stand-in chat answer the card, to the end.
    for (let round = 0; round < 6; round++) await settle();
  }

  return {
    name: scene.name,
    snapshots,
    posted,
    created: [...new Set(page.created)].sort(),
    attributes: page.attributesSet,
    root: {
      theme: page.documentElement.getAttribute("data-theme"),
      properties: page.documentElement.style.properties,
    },
    focused: page.focused,
    traps: page.traps,
    errors,
  };
}

async function main() {
  const [cardFile, scenesFile] = process.argv.slice(2);
  if (!cardFile || !scenesFile) {
    process.stderr.write("usage: node run.js <card.html> <scenes.json>\n");
    process.exit(2);
  }
  const html = fs.readFileSync(cardFile, "utf8");
  const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)];
  if (scripts.length !== 1) {
    process.stderr.write(`the card holds ${scripts.length} scripts, and one is expected\n`);
    process.exit(2);
  }
  const scenes = JSON.parse(fs.readFileSync(scenesFile, "utf8"));
  const reports = [];
  for (const scene of scenes) reports.push(await play(scripts[0][1], scene));
  process.stdout.write(JSON.stringify(reports));
}

main().catch((error) => {
  process.stderr.write(`${(error && error.stack) || error}\n`);
  process.exit(1);
});
