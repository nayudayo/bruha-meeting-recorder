// The sentences the main window shows for the app's states. The two upload sentences are the app's
// own constants (`recorder_core::upload::MSG_TRANSCRIPT_LOCAL`, `MSG_TRANSCRIPT_WAITING`), repeated
// here word for word; `sentences.test.ts` keeps them from drifting apart by reading the Rust file.

import type {
  LibraryEntry,
  RecordView,
  TranscriptUploadState,
  UploadNote,
  UploadState,
} from "./api";

export const MSG_TRANSCRIPT_LOCAL = "Transcript saved on this computer";
export const MSG_TRANSCRIPT_WAITING =
  "Transcript uploads after the recording upload succeeds.";
export const MSG_UPLOADING_TRANSCRIPT = "Uploading the transcript to bruhaOS";
export const MSG_NEEDS_MODEL =
  "Download a transcription model first (Engines).";

/** How the recording's own upload reads in a row. Nothing for a recording that is not queued. */
export function recordingUploadLine(state: UploadState): string | null {
  switch (state.state) {
    case "NotQueued":
      return null;
    case "Queued":
      return "Upload waiting";
    case "Uploading":
      return "Uploading";
    case "Done":
      return "On bruhaOS";
    case "Failed":
      return `Upload failed: ${state.detail}`;
    case "Dropped":
      return `Not uploaded: ${state.detail}`;
  }
}

/** How the newest transcript's trip to bruhaOS reads. Every state has a sentence. */
export function transcriptUploadLine(state: TranscriptUploadState): string {
  switch (state.state) {
    case "LocalOnly":
      return MSG_TRANSCRIPT_LOCAL;
    case "NotQueued":
      return "Transcript not uploaded";
    case "WaitingForRecording":
      return MSG_TRANSCRIPT_WAITING;
    case "Queued":
      return "Transcript waiting to upload";
    case "Uploading":
      return "Uploading the transcript";
    case "Done":
      return "Transcript on bruhaOS";
    case "Failed":
      return `Transcript upload failed: ${state.detail}`;
    case "Dropped":
      return `Transcript not uploaded: ${state.detail}`;
  }
}

/** What `transcribe_status` `done` says about the upload, as the app words it (`UploadNote::text`). */
export function uploadNoteText(note: UploadNote): string {
  switch (note.state) {
    case "queued":
      return MSG_UPLOADING_TRANSCRIPT;
    case "upload_off":
      return `${MSG_TRANSCRIPT_LOCAL} (upload is off)`;
    case "local_only":
      return MSG_TRANSCRIPT_LOCAL;
    case "not_queued":
      return `${MSG_TRANSCRIPT_LOCAL}: ${note.detail}`;
  }
}

/** The two lines a row shows in its status cell: the transcript, then where it or the recording went. */
export function rowStatus(entry: LibraryEntry): {
  transcript: { on: boolean; text: string };
  detail: string | null;
} {
  if (entry.transcript === "Saved") {
    return {
      transcript: { on: true, text: "Transcript" },
      detail: transcriptUploadLine(entry.transcript_upload),
    };
  }
  const draft = entry.live_transcript;
  return {
    transcript: {
      on: false,
      text: draft ? "Live draft only" : "No transcript",
    },
    detail: recordingUploadLine(entry.upload),
  };
}

export function recordAlertText(
  alert: NonNullable<RecordView["alert"]>,
): string {
  switch (alert) {
    case "desktop_denied":
      return "Can't save to the Desktop. Allow access in your system settings.";
    case "meeting_silent":
      return "Meeting audio is silent. Check that sound is playing and recording is allowed.";
    case "save_incomplete":
      return "A recording did not finish saving. It finishes the next time Bruha Recorder starts.";
    case "detector_broken":
      return "Meet detection is not working. Use Start recording.";
  }
}

export const MIC_LOST_TEXT = "Mic disconnected, still recording";

/** The app's own sentence (`updates::BUSY_RECORDING`); `sentences.test.ts` keeps them equal. */
export const MSG_UPDATE_BUSY = "Finish the recording to update.";
