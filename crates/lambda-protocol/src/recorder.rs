//! The host's recorder and player: the transport requests and the state
//! that every client sees.
//!
//! The recorder records the engine outputs from [`lambda_model::VIRTUAL_BASE`]
//! (its tracks) to WAV files in the host's `recordings` folder. The player
//! plays one of those files into the engine inputs from the same channel.
//! The operator patches both with the normal patch.

use minicbor::{Decode, Encode};

/// The free space that the recorder keeps on the disk of its folder: it
/// does not start a recording with less free, and stops one there (1 GiB).
pub const RECORDER_RESERVE_BYTES: u64 = 1024 * 1024 * 1024;

/// A request to the recorder or the player. The host answers `Done`, or
/// `HostRefused` with the reason, and sends the new state to every client.
/// CDDL `recorder-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum RecorderRequest {
    /// Starts a new file of tracks 1 to `tracks`. Refused while a
    /// recording runs, without a running clock, or with less free space
    /// than [`RECORDER_RESERVE_BYTES`].
    #[n(0)]
    Record {
        /// The track count, 1 to [`RecorderState::tracks`].
        #[n(0)]
        tracks: u16,
        /// The sample format of the file: [`SampleFormat::Int24`] or
        /// [`SampleFormat::Float32`].
        #[n(1)]
        format: SampleFormat,
    },
    /// Stops the recording and closes its file.
    #[n(1)]
    Stop,
    /// Loads a file of the folder into the player, paused at its start;
    /// `None` unloads it. A file at another rate than the engine plays
    /// resampled. Refused for a file with more tracks than the player has.
    #[n(2)]
    Load(#[n(0)] Option<String>),
    /// Plays the loaded file from its position; at its end, from its start.
    #[n(3)]
    Play,
    /// Pauses the player at its position.
    #[n(4)]
    Pause,
    /// Moves the player to this frame, at the engine rate.
    #[n(5)]
    Locate(#[n(0)] u64),
    /// Plays the file again from its start at its end, or not.
    #[n(6)]
    Loop(#[n(0)] bool),
    /// Reads the folder and the free space again: for files that the
    /// operator copied in. The host also reads them at its start, after
    /// each take, and every 2 s while a take runs.
    #[n(7)]
    Refresh,
    /// Asks for the part of a file of the folder from byte `offset`, at
    /// most [`crate::MAX_CHUNK`] bytes. Answer: `RecordingChunk`. Refused
    /// for a file that records.
    #[n(8)]
    Download {
        /// The file name.
        #[n(0)]
        name: String,
        /// The byte offset.
        #[n(1)]
        offset: u64,
    },
    /// Sends the next part of a WAV or FLAC file for the folder. Parts
    /// come in order from offset 0; offset 0 starts the file again. After
    /// the last part the file joins the folder if the player plays it,
    /// never over a file. Answer: `Done` for each part,
    /// `Failed(ChunkOrder)` for a part out of order. Refused for a name that
    /// is not a plain `.wav` or `.flac` file name, that the folder, a take
    /// or another client's upload has, and when the file would leave less
    /// than [`RECORDER_RESERVE_BYTES`] free. An upload with no part for
    /// 60 s ends.
    #[n(9)]
    Upload {
        /// The file name.
        #[n(0)]
        name: String,
        /// The part.
        #[n(1)]
        chunk: crate::Chunk,
    },
    /// Deletes a file of the folder. Refused for the file in the player
    /// and the file that records.
    #[n(10)]
    Delete(#[n(0)] String),
    /// Renames a file of the folder, with the refusals of `Delete` and
    /// `Upload`.
    #[n(11)]
    Rename {
        /// The file name now.
        #[n(0)]
        from: String,
        /// The new name.
        #[n(1)]
        to: String,
    },
}

/// The sample format of a WAV file. CDDL `sample-format`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum SampleFormat {
    /// 16-bit integer. The player reads it; the recorder does not write it.
    #[n(0)]
    Int16,
    /// 24-bit integer.
    #[n(1)]
    Int24,
    /// 32-bit integer. The player reads it; the recorder does not write it.
    #[n(2)]
    Int32,
    /// 32-bit float.
    #[n(3)]
    Float32,
}

impl SampleFormat {
    /// The bytes of one sample.
    pub const fn bytes(self) -> u16 {
        match self {
            Self::Int16 => 2,
            Self::Int24 => 3,
            Self::Int32 | Self::Float32 => 4,
        }
    }
}

/// The state of the recorder and the player. The host sends it to every
/// client after its host report, when it changes, and five times a second
/// while a recording or the player runs. CDDL `recorder-state`.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecorderState {
    /// Key 0: the recorder tracks: engine outputs from `VIRTUAL_BASE`.
    #[n(0)]
    pub tracks: u16,
    /// Key 1: the player tracks: engine inputs from `VIRTUAL_BASE`.
    #[n(1)]
    pub players: u16,
    /// Key 2: the recording that runs. Absent: none.
    #[n(2)]
    pub recording: Option<Recording>,
    /// Key 3: the file in the player. Absent: none.
    #[n(3)]
    pub player: Option<Player>,
    /// Key 4: the WAV files of the folder, by name.
    #[n(4)]
    pub files: Vec<RecordingFile>,
    /// Key 5: the free bytes on the disk of the folder. Absent: not known.
    #[n(5)]
    pub free_bytes: Option<u64>,
    /// Key 6: the last thing that went wrong, in words: a stop at low disk
    /// space, a write error, a refused file. Absent: none since the last
    /// request that worked.
    #[n(6)]
    pub notice: Option<String>,
    /// Key 7: the gaps of the recording: each time an audio session
    /// restart stopped it, from the last start of a recording on. Absent:
    /// none.
    #[cbor(n(7), default, skip_if = "Vec::is_empty")]
    pub gaps: Vec<RecordingGap>,
}

/// A gap in a recording: an engine session restart stopped its take.
/// CDDL `recording-gap`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingGap {
    /// Key 0: the take file that stopped.
    #[n(0)]
    pub stopped: String,
    /// Key 1: the take file that the recording goes on in. Absent: it did
    /// not go on (no clock, or another engine rate); the notice says why.
    #[n(1)]
    pub resumed: Option<String>,
    /// Key 2: the time without recording, in ms, about.
    #[n(2)]
    pub millis: u64,
}

/// A recording that runs. CDDL `recording`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Recording {
    /// Key 0: the file name. Absent until the file is open.
    #[n(0)]
    pub file: Option<String>,
    /// Key 1: the track count.
    #[n(1)]
    pub tracks: u16,
    /// Key 2: the sample format.
    #[n(2)]
    pub format: SampleFormat,
    /// Key 3: the frames recorded, at the engine rate.
    #[n(3)]
    pub frames: u64,
    /// Key 4: the frames lost because the disk did not keep up. The file
    /// is shorter by as much.
    #[n(4)]
    pub dropped: u64,
    /// Key 5: the peak of each track since the last state, linear.
    #[cbor(n(5), with = "lambda_model::cbor::floats")]
    pub levels: Vec<f32>,
}

/// The file in the player. CDDL `player`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Player {
    /// Key 0: the file name.
    #[n(0)]
    pub file: String,
    /// Key 1: the track count.
    #[n(1)]
    pub tracks: u16,
    /// Key 2: the length in frames, at the engine rate.
    #[n(2)]
    pub frames: u64,
    /// Key 3: the position in frames, at the engine rate.
    #[n(3)]
    pub position: u64,
    /// Key 4: true while it plays.
    #[n(4)]
    pub playing: bool,
    /// Key 5: true if it plays again from the start at its end.
    #[n(5)]
    pub looping: bool,
    /// Key 6: blocks that played silence because the disk did not keep up.
    #[n(6)]
    pub underruns: u64,
    /// Key 7: the peak of each track since the last state, linear.
    #[cbor(n(7), with = "lambda_model::cbor::floats")]
    pub levels: Vec<f32>,
}

/// A WAV or FLAC file of the folder. CDDL `recording-file`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingFile {
    /// Key 0: the file name.
    #[n(0)]
    pub name: String,
    /// Key 1: the track count.
    #[n(1)]
    pub tracks: u16,
    /// Key 2: the sample rate in Hz.
    #[n(2)]
    pub rate: u32,
    /// Key 3: the sample format.
    #[n(3)]
    pub format: SampleFormat,
    /// Key 4: the length in frames.
    #[n(4)]
    pub frames: u64,
    /// Key 5: the size of the file in bytes.
    #[n(5)]
    pub bytes: u64,
    /// Key 6: the frames that its recording lost because the disk did not
    /// keep up. 0 for a file that lost none or that another program wrote.
    #[n(6)]
    pub lost: u64,
    /// Key 7: the file kind.
    #[n(7)]
    pub kind: FileKind,
}

/// The kind of a file of the folder. CDDL `file-kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum FileKind {
    /// RIFF WAVE or RF64.
    #[n(0)]
    Wav,
    /// FLAC. The player plays it; the recorder does not write it.
    #[n(1)]
    Flac,
}
