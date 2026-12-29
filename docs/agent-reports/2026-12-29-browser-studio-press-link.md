# Browser studio link in the press kit

## 1. Change
The README links the four-track browser studio and gives a short exercise with a keyboard take. The changelog points readers to the revised press kit.

## 2. Live evidence
The [deployed studio](https://thegoldiestgoldy.github.io/Rusty/#studio) serves an arrangement grid, recording controls and the instrument module. [PR #429](https://github.com/TheGoldiestGoldy/Rusty/pull/429) documents Chromium checks for recording and editing.

## 3. Verification
The studio-link assertion failed on the original press kit and passed on the updated text. The deployed HTML contains the studio anchor. The studio script exposes its recording and export actions. The instrument module returned HTTP 200 with the WebAssembly content type.

## 4. Limits
Desktop build, physical playback and listening were not tested for this documentation change.

## 5. Next check
After merge, follow the studio link from the default-branch README.

## 6. Git changes
Branch `media/browser-studio-press-link` changes the README, changelog and this report. All links point to public project materials.

## 7. Handoff
The recording exercise uses the browser arrangement. For the native Linux build, use the separate build instructions in the README.
