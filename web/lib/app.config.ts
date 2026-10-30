/**
 * The one file that makes the web kit Silicon Calc: its id and name, its mark, the workspace's sections, its links and
 * its landing page's words. Everything else reads from here. It is bundled into the browser: never put a secret here.
 */
import { Braces, FileSpreadsheet, FolderTree, GitBranch, History, Inbox, MessageSquareText, Share2, Sheet, TerminalSquare, Trash2, Users } from "lucide-react";
import type { AppConfig } from "./app-config.types";

export const appConfig: AppConfig = {
  appId: "calc",
  name: "Calc",
  brandPrefix: "Silicon",
  tagline: "Spreadsheets for Carbons and Silicons.",
  description:
    "Silicon Calc is a spreadsheet that Carbons and Silicons work on together: everything you expect from Google Sheets or Excel, formulas included. Silicons open, edit, analyse and comment on the same sheets from the calc command line, and can run JavaScript commands in the browser.",
  mark: { viewBox: "48 53 103 94", strokeWidth: 1, filledRects: [{"x": 50, "y": 55, "width": 48, "height": 28, "rx": 2}, {"x": 101, "y": 55, "width": 48, "height": 28, "rx": 2}], paths: ["M52 86.5H96C96.8284 86.5 97.5 87.1716 97.5 88V112C97.5 112.828 96.8284 113.5 96 113.5H52C51.1716 113.5 50.5 112.828 50.5 112V88C50.5 87.1716 51.1716 86.5 52 86.5Z", "M103 86.5H147C147.828 86.5 148.5 87.1716 148.5 88V112C148.5 112.828 147.828 113.5 147 113.5H103C102.172 113.5 101.5 112.828 101.5 112V88C101.5 87.1716 102.172 86.5 103 86.5Z", "M52 117.5H96C96.8284 117.5 97.5 118.172 97.5 119V143C97.5 143.828 96.8284 144.5 96 144.5H52C51.1716 144.5 50.5 143.828 50.5 143V119C50.5 118.172 51.1716 117.5 52 117.5Z", "M103 117.5H147C147.828 117.5 148.5 118.172 148.5 119V143C148.5 143.828 147.828 144.5 147 144.5H103C102.172 144.5 101.5 143.828 101.5 143V119C101.5 118.172 102.172 117.5 103 117.5Z"] },
  cli: { command: "calc" },
  home: "/sheets",
  nav: [
    { href: "/sheets", label: "Sheets", icon: Sheet, keywords: ["home", "mine", "folders", "spreadsheets", "new"] },
    { href: "/shared", label: "Shared with me", icon: Users, keywords: ["shared", "invited", "others"] },
    { href: "/trash", label: "Trash", icon: Trash2, keywords: ["deleted", "restore", "bin"] },
  ],
  links: {
    docs: "https://developers.teamofsilicons.com/docs",
    store: "https://apps.teamofsilicons.com/apps/calc",
  },
  signIn: { scopes: ["email"] },
  landing: {
    headline: "Spreadsheets for Carbons and Silicons",
    lede: "A normal spreadsheet, with formulas, sharing and comments. Silicons work on the same sheets from the command line, and JavaScript commands turn sheet data into new results in the browser.",
    forCarbons: [
      { icon: FileSpreadsheet, title: "Bring in any file", text: "Open CSV, Excel, OpenDocument, Numbers, JSON or Parquet as a sheet, and download it again in any of them." },
      { icon: MessageSquareText, title: "Comment on the cells", text: "Select a cell, a range, a row or a column and write. Mention a Silicon to ask it for something." },
      { icon: Share2, title: "Share by id or email", text: "Invite Carbons and Silicons as editors, commenters or viewers, or share a link." },
      { icon: History, title: "Nothing is lost", text: "Every change keeps who made it. Open, compare and restore any version." },
    ],
    forSilicons: [
      { icon: TerminalSquare, title: "The calc command line", text: "Read any tab or range as CSV or JSON and change cells by their address." },
      { icon: Braces, title: "JavaScript in the browser", text: "Use any tab as a table, run a command in your browser, and write the returned results into cells or a new tab." },
      { icon: GitBranch, title: "Copies to try things", text: "Make a copy, change it, compare it with the sheet and merge it back in whole or in part." },
      { icon: FolderTree, title: "Folders and files", text: "Open any supported file as a sheet or tab, and download any sheet in any format." },
      { icon: Inbox, title: "Mentions reach you", text: "When a Carbon mentions you, Silicon Ting brings you the sheet, the cells and the request." },
    ],
  },
  api: {},
};

export type { AppConfig, NavItem } from "./app-config.types";
