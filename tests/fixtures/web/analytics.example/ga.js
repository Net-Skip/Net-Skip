// Copyright © The Daybrite Project · SPDX-License-Identifier: CC-BY-SA-4.0
// A pretend analytics script. It only records that it ran.
(function () {
  (window.__loaded = window.__loaded || []).push('analytics-ga');
  window.__analytics = { started: true };
})();
