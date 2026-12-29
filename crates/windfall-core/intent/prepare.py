"""Turns two public datasets into lines for the trainer (`intent | phrase`).

  MASSIVE   https://huggingface.co/datasets/mteb/amazon_massive_intent  {train,validation,test}/{en,hi}.json.gz
  CLINC150  https://huggingface.co/datasets/clinc/clinc_oos             plus/*.parquet (needs pyarrow)

Save them in FOLDER as m-train-en.json.gz ... and c-train.parquet ..., then:
  python prepare.py FOLDER
  cargo run --release -p windfall-core --example train_intent -- with FOLDER

The labels are for a talking speaker, not a PC, and some are wrong ("please
decrease the volume" as volume up), so volume and music lines count only when
the English words agree with the label. Unclear lines are left out. Hindi lines
take the label of the English line with the same id.
"""
import gzip, json, re, sys

D = sys.argv[1]
NUM = "zero ten twenty thirty forty fifty sixty seventy eighty ninety hundred max maximum full half".split()
MORE = {"until", "till", "when", "while", "after", "before", "if", "unless", "hour", "hours", "minute", "minutes", "seconds", "tomorrow", "tonight", "morning", "and", "then", "but", "dont", "not", "never", "without"}
COMMANDS = {"open", "launch", "close", "quit", "search", "google", "find", "look", "youtube", "scroll", "zoom", "copy", "paste", "undo", "redo", "refresh", "save", "minimize", "maximize", "screenshot", "info", "information"}
PLAIN_PLAY = set("play some a the my me music song songs please can you i want to listen start resume pause stop hear put on this playing turn olly hey could would like for now track unpause".split())


def label(lab, text):
    w = re.sub(r"[^a-z0-9 ]", "", text.lower().replace("-", " ")).split()
    s = set(w)
    if not w or "youtube" in s:
        return None
    if lab in ("audio_volume_up", "audio_volume_down", "audio_volume_mute", "change_volume"):
        if s & MORE:
            return "other"
        if s & set(NUM) or any(x.isdigit() for x in w):
            if s & set("one two three four five six seven eight nine".split()):
                return None
            hits = [x for x in w if x in NUM or x.isdigit()]
            n = {"half": 50, "full": 100, "max": 100, "maximum": 100, "hundred": 100}.get(hits[0], NUM.index(hits[0]) * 10 if hits[0] in NUM else 0)
            n = int(hits[0]) if hits[0].isdigit() else n
            return f"vol_set {n}" if len(hits) == 1 and n <= 100 and s & {"to", "at"} and s & {"volume", "sound", "audio", "music", "speaker", "speakers"} else None
        up = s & {"up", "louder", "increase", "raise", "raised", "higher", "boost", "loudly"} or {"hear"} <= s and s & {"cant", "cannot", "barely", "unable", "couldnt", "hardly"}
        down = s & {"down", "lower", "decrease", "reduce", "quieter", "softer", "low", "reduced"} or "too loud" in text or "really loud" in text
        mute = s & {"mute", "muted", "silence", "silent", "quiet"} or {"off", "sound"} <= s or {"off", "speakers"} <= s or {"off", "speaker"} <= s or {"off", "volume"} <= s
        if s & {"unmute", "bass", "repeat", "answer", "radio", "alarm", "shut"}:
            return None
        found = [n for n, v in (("vol_up", up), ("vol_down", down), ("mute", mute)) if v]
        want = {"audio_volume_up": "vol_up", "audio_volume_down": "vol_down", "audio_volume_mute": "mute"}.get(lab)
        return found[0] if len(found) == 1 and want in (None, found[0]) else None
    if lab == "next_song":
        return None if s & MORE else "next_track"
    if lab in ("play_music", "music_settings", "play_radio", "play_podcasts", "play_audiobook", "music_likeness"):
        if s & {"next", "previous", "last", "skip", "again", "back", "different", "another", "else"}:
            return None
        if lab == "play_music" and s <= PLAIN_PLAY and s & {"music", "song", "songs"}:
            return "play_pause"
        return "other"
    if lab in ("cancel", "repeat", "general_greet") or w[0] in COMMANDS or (len(w) > 1 and w[0] in {"please", "can", "olly", "hey"} and s & COMMANDS):
        return None
    return "other"


def massive(part, lang):
    read = lambda l: [json.loads(x) for x in gzip.open(f"{D}/m-{part}-{l}.json.gz", "rt", encoding="utf-8")]
    en = {r["id"]: label(r["label_text"], r["text"]) for r in read("en")}
    out = [(en.get(r["id"]), r["text"]) for r in read(lang)]
    # Hindi numbers are not read yet.
    return [(a, t) for a, t in out if lang == "en" or not (a or "").startswith("vol_set")]


def clinc(part):
    import pyarrow.parquet as pq
    t = pq.read_table(f"{D}/c-{part}.parquet")
    names = json.loads(t.schema.metadata[b"huggingface"])["info"]["features"]["intent"]["names"]
    return [(label(names[a], b), b) for a, b in zip(t["intent"].to_pylist(), t["text"].to_pylist())]


def write(name, rows):
    seen, n = set(), 0
    with open(f"{D}/{name}.txt", "w", encoding="utf-8", newline="\n") as f:
        for a, t in rows:
            t = " ".join(t.split())
            if a and t and t not in seen and "|" not in t:
                seen.add(t)
                f.write(f"{a} | {t}\n")
                n += 1
    print(f"{name}: {n}")


write("train", massive("train", "en") + massive("train", "hi") + clinc("train"))
write("tune", massive("test", "en") + massive("validation", "hi") + clinc("validation"))
write("final-en", massive("validation", "en"))
write("final-hi", massive("test", "hi"))
write("final-clinc", clinc("test"))
