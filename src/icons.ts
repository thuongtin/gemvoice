// The app's icons: small SVGs with the Night Gem colors drawn in, one file per color they appear in.

import check from "./icons/check.svg";
import copyChip from "./icons/copy-chip.svg";
import copy from "./icons/copy.svg";
import logo from "./icons/logo.svg";
import micOnGem from "./icons/mic-on-gem.svg";
import mic from "./icons/mic.svg";
import navFileOn from "./icons/nav-file-on.svg";
import navFile from "./icons/nav-file.svg";
import navHistoryOn from "./icons/nav-history-on.svg";
import navHistory from "./icons/nav-history.svg";
import navHomeOn from "./icons/nav-home-on.svg";
import navHome from "./icons/nav-home.svg";
import navSettingsOn from "./icons/nav-settings-on.svg";
import navSettings from "./icons/nav-settings.svg";
import navVocabularyOn from "./icons/nav-vocabulary-on.svg";
import navVocabulary from "./icons/nav-vocabulary.svg";
import paste from "./icons/paste.svg";
import search from "./icons/search.svg";
import trash from "./icons/trash.svg";
import warn from "./icons/warn.svg";

export const ICONS = { check, copy, copyChip, logo, mic, micOnGem, paste, search, trash, warn };

/** Each sidebar page's icon, idle and selected. */
export const NAV_ICONS = {
  home: { idle: navHome, on: navHomeOn },
  history: { idle: navHistory, on: navHistoryOn },
  vocabulary: { idle: navVocabulary, on: navVocabularyOn },
  file: { idle: navFile, on: navFileOn },
  settings: { idle: navSettings, on: navSettingsOn },
};
