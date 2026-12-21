(() => {
  const MAX_NODES = 10000;
  const VOID_ELEMENTS = new Set([
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link",
    "meta", "param", "source", "track", "wbr"
  ]);
  const escapeText = value => String(value)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
  const escapeAttribute = value => escapeText(value).replace(/"/g, "&quot;");
  const nodeList = values => {
    Object.defineProperty(values, "item", {
      configurable: true,
      value(index) {
        const position = Number(index);
        return Number.isInteger(position) && position >= 0 && position < values.length
          ? values[position] : null;
      }
    });
    return values;
  };
  const serialize = node => {
    if (node.nodeType === 3) return escapeText(node.data);
    if (node.nodeType === 8) return `<!--${node.data}-->`;
    if (node.nodeType === 9) return node._children.map(serialize).join("");
    const name = node.localName;
    const attributes = [...node._attributes]
      .map(([key, value]) => ` ${key}="${escapeAttribute(value)}"`)
      .join("");
    if (VOID_ELEMENTS.has(name)) return `<${name}${attributes}>`;
    return `<${name}${attributes}>${node._children.map(serialize).join("")}</${name}>`;
  };
  const matches = (node, selector) => {
    if (node.nodeType !== 1) return false;
    return selector.split(",").some(part => {
      const value = part.trim();
      if (!value) return false;
      if (value === "*") return true;
      if (value.startsWith("#")) return node.id === value.slice(1);
      const attribute = value.match(/^\[([^\]=\s]+)(?:\s*=\s*["']?([^"'\]]+)["']?)?\]$/);
      if (attribute) {
        const actual = node.getAttribute(attribute[1]);
        return actual !== null && (attribute[2] === undefined || actual === attribute[2]);
      }
      const pieces = value.split(".");
      const tag = pieces.shift();
      if (tag && tag !== "*" && node.localName !== tag.toLowerCase()) return false;
      if (pieces.length && !pieces.every(name => node.classList.contains(name))) return false;
      if (value.startsWith(".")) return node.classList.contains(value.slice(1));
      return !!tag;
    });
  };
  const createDocument = snapshot => {
    const parsed = JSON.parse(snapshot);
    if (!Array.isArray(parsed.nodes) || parsed.nodes.length > MAX_NODES) {
      throw new RangeError("DOMParser node limit exceeded");
    }
    let documentRef = null;
    const makeNode = raw => {
      const isElement = raw.kind === "element";
      const type = raw.kind === "document" ? 9 : isElement ? 1 : raw.kind === "text" ? 3 : 8;
      const attributes = new Map((raw.attrs || []).map(([name, value]) => [String(name).toLowerCase(), String(value)]));
      const node = {
        nodeType: type,
        nodeName: raw.kind === "document" ? "#document" : isElement ? raw.name.toUpperCase() : type === 3 ? "#text" : "#comment",
        localName: isElement ? raw.name : undefined,
        _data: raw.data || "",
        _attributes: attributes,
        _parent: null,
        _children: []
      };
      const descendants = selector => {
        const found = [];
        const pending = node._children.slice().reverse();
        while (pending.length) {
          const child = pending.pop();
          if (child.nodeType === 1 && matches(child, String(selector))) found.push(child);
          for (let index = child._children.length - 1; index >= 0; index -= 1) {
            pending.push(child._children[index]);
          }
        }
        return nodeList(found);
      };
      Object.defineProperties(node, {
        parentNode: { enumerable: true, get: () => node._parent },
        parentElement: { enumerable: true, get: () => node._parent && node._parent.nodeType === 1 ? node._parent : null },
        ownerDocument: { enumerable: true, get: () => type === 9 ? null : documentRef },
        childNodes: { enumerable: true, get: () => nodeList(node._children.slice()) },
        children: { enumerable: true, get: () => nodeList(node._children.filter(child => child.nodeType === 1)) },
        firstChild: { enumerable: true, get: () => node._children[0] || null },
        lastChild: { enumerable: true, get: () => node._children[node._children.length - 1] || null },
        firstElementChild: { enumerable: true, get: () => node._children.find(child => child.nodeType === 1) || null },
        lastElementChild: { enumerable: true, get: () => {
          for (let index = node._children.length - 1; index >= 0; index -= 1) {
            if (node._children[index].nodeType === 1) return node._children[index];
          }
          return null;
        } },
        nextSibling: { enumerable: true, get: () => {
          if (!node._parent) return null;
          const index = node._parent._children.indexOf(node);
          return index < 0 ? null : node._parent._children[index + 1] || null;
        } },
        previousSibling: { enumerable: true, get: () => {
          if (!node._parent) return null;
          const index = node._parent._children.indexOf(node);
          return index <= 0 ? null : node._parent._children[index - 1];
        } },
        textContent: { enumerable: true, get: () => {
          if (type === 3 || type === 8) return node._data;
          return node._children.filter(child => child.nodeType !== 8).map(child => child.textContent).join("");
        }, set: value => {
          if (type === 3 || type === 8) {
            node._data = String(value);
            return;
          }
          for (const child of node._children.slice()) node.removeChild(child);
          const text = String(value);
          if (text) node.appendChild(makeNode({ kind: "text", data: text, attrs: [] }));
        } },
        nodeValue: { enumerable: true, get: () => type === 3 || type === 8 ? node._data : null, set: value => {
          if (type === 3 || type === 8) node._data = value == null ? "" : String(value);
        } },
        data: { enumerable: true, get: () => type === 3 || type === 8 ? node._data : undefined, set: value => {
          if (type === 3 || type === 8) node._data = String(value);
        } },
        innerHTML: { enumerable: true, get: () => node._children.map(serialize).join(""), set: value => {
          if (type !== 1) throw new TypeError("innerHTML requires an element");
          const fragment = createDocument(globalThis.__kilnHtmlParserBridge.parse(String(value))).body;
          for (const child of node._children.slice()) node.removeChild(child);
          if (fragment) for (const child of fragment._children.slice()) node.appendChild(child);
        } },
        outerHTML: { enumerable: true, get: () => type === 1 ? serialize(node) : node.innerHTML },
        className: { enumerable: true, get: () => node.getAttribute("class") || "", set: value => node.setAttribute("class", value) },
        id: { enumerable: true, get: () => node.getAttribute("id") || "", set: value => node.setAttribute("id", value) },
        documentElement: { enumerable: true, get: () => type === 9 ? node._children.find(child => child.nodeType === 1) || null : undefined },
        head: { enumerable: true, get: () => type === 9 ? descendants("head")[0] || null : undefined },
        body: { enumerable: true, get: () => type === 9 ? descendants("body")[0] || null : undefined }
      });
      node.hasChildNodes = () => node._children.length > 0;
      node.getAttribute = name => {
        const key = String(name).toLowerCase();
        return node._attributes.has(key) ? node._attributes.get(key) : null;
      };
      node.hasAttribute = name => node._attributes.has(String(name).toLowerCase());
      node.setAttribute = (name, value) => node._attributes.set(String(name).toLowerCase(), String(value));
      node.removeAttribute = name => node._attributes.delete(String(name).toLowerCase());
      node.querySelectorAll = selector => descendants(selector);
      node.querySelector = selector => descendants(selector)[0] || null;
      node.getElementsByTagName = name => descendants(String(name) === "*" ? "*" : String(name).toLowerCase());
      node.getElementsByClassName = names => {
        const wanted = String(names).trim().split(/\s+/).filter(Boolean);
        return nodeList(descendants("*").filter(item => wanted.every(name => item.classList.contains(name))));
      };
      node.matches = selector => matches(node, String(selector));
      node.classList = {
        contains(name) { return node.className.split(/\s+/).filter(Boolean).includes(String(name)); }
      };
      const detach = child => {
        if (!child || !Array.isArray(child._children)) throw new TypeError("Node required");
        if (child._parent) {
          const siblings = child._parent._children;
          const index = siblings.indexOf(child);
          if (index >= 0) siblings.splice(index, 1);
          child._parent = null;
        }
      };
      node.appendChild = child => {
        detach(child);
        node._children.push(child);
        child._parent = node;
        return child;
      };
      node.insertBefore = (child, reference) => {
        if (reference == null) return node.appendChild(child);
        const indexBeforeDetach = node._children.indexOf(reference);
        if (indexBeforeDetach < 0) throw new Error("Reference node is not a child");
        if (child === reference) return child;
        detach(child);
        const index = node._children.indexOf(reference);
        node._children.splice(index < 0 ? indexBeforeDetach : index, 0, child);
        child._parent = node;
        return child;
      };
      node.removeChild = child => {
        const index = node._children.indexOf(child);
        if (index < 0) throw new Error("Node is not a child");
        node._children.splice(index, 1);
        child._parent = null;
        return child;
      };
      node.remove = () => { if (node._parent) node._parent.removeChild(node); };
      return node;
    };
    const nodes = parsed.nodes.map(makeNode);
    for (let index = 0; index < parsed.nodes.length; index += 1) {
      for (const childId of parsed.nodes[index].children || []) {
        const parent = nodes[index];
        const child = nodes[childId];
        if (!child) throw new TypeError("Invalid parsed DOM tree");
        parent._children.push(child);
        child._parent = parent;
      }
    }
    const document = nodes[parsed.root];
    if (!document || document.nodeType !== 9) throw new TypeError("Invalid parsed document");
    documentRef = document;
    return document;
  };
  globalThis.__kilnCreateParsedDocument = createDocument;
  globalThis.DOMParser = class DOMParser {
    parseFromString(input, mimeType) {
      const originalType = String(mimeType);
      const type = originalType.split(";", 1)[0].trim().toLowerCase();
      if (type !== "text/html") throw new TypeError(`Unsupported MIME type: ${originalType}`);
      const snapshot = globalThis.__kilnHtmlParserBridge.parse(String(input));
      return createDocument(snapshot);
    }
  };
})();
