import "$lib/app.css";
import { mount } from "svelte";
import { applyThemeToDocument } from "$lib/runtime/theme-fonts";
import DocumentWindow from "$lib/documents/DocumentWindow.svelte";

const followSystem = () => applyThemeToDocument("system");
followSystem();
window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", followSystem);
mount(DocumentWindow, { target: document.body });
