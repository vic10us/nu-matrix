# nu-matrix command language

Statements end with `;`. `=` sets a value, `+=` / `-=` change it, `= ?` queries (the reply holds the
value). Channels are numbered from 1; `[a..b]` is a range. Slot addresses: `<slot>.IN[n]` for an
input channel, `<slot>.OUT[n]` for an output channel (WIN slots already end in .IN / .OUT:
`WIN1.IN[1]`, `WIN1.OUT[2]`). Errors are logged as `*** Request Error ***`,
`*** Unknown request ***` or `*** Unsupported ***`.

## Points (routing grid)

    Point(ASIO32.IN[1],WIN1.OUT[1]).dBGain = 0;      create or set (dB, -60 … +12)
    Point(ASIO32.IN[1],WIN1.OUT[1]).dBGain += 3;
    Point(ASIO32.IN[1],WIN1.OUT[1]).Mute = 1;        0 / 1
    Point(ASIO32.IN[1],WIN1.OUT[1]).Phase = 1;       reverse the phase
    Point(ASIO32.IN[1],WIN1.OUT[1]).Reset;           remove the point
    Point(VASIO8.IN[1..2],VASIO8.OUT[1..2]).dBGain = ?;

## Zones (rectangular blocks: first input/output : last input/output)

    Zone(ASIO32.IN[1],WIN1.OUT[1]:ASIO32.IN[8],WIN1.OUT[8]).dBGain = -6;
    Zone(ASIO32.IN[1],WIN1.OUT[1]:ASIO32.IN[8],WIN1.OUT[8]).Reset;
    Zone(ASIO32.IN[1],WIN1.OUT[1]:ASIO32.IN[8],WIN1.OUT[8]).StoreInPresetPatch = 3;

## Channel names

    Input(ASIO32.IN[1]).Name = "Mic";
    Output(WIN1.OUT[1]).Reset = 1;

## Preset patches (1 … 64)

    PresetPatch[1].Recall;   PresetPatch[1].Apply;   PresetPatch[1].Unapply;   PresetPatch[1].Select;
    PresetPatch[1].Gain = -3;   PresetPatch[1].Mute = 1;   PresetPatch[1].Name = "Live";
    PresetPatch[1].SaveAs = "C:\presets\live.xml";   PresetPatch[1].Load = "C:\presets\live.xml";
    PresetPatch[1].Copy;   PresetPatch[2].Paste;   PresetPatch[1].Delete;

## Slots and devices

    Slot(ASIO32).Device.ASIO = "Focusrite USB ASIO";
    Slot(WIN1.IN).Device.WDM = "Microphone (USB Audio)";      also .MME and .KS
    Slot(WIN1.IN).Device = "";                                remove the device
    Slot(ASIO32).Master = 1;   Slot(CLOCK).Master = 1;        clock master
    Slot(VASIO8).Online = 1;                                  virtual slots: VASIO, VAIO, VBAN
    Slot(VBAN1).Color = 2;

## Application

    Command.Restart;   Command.Shutdown;   Command.Show = 1;
    Command.Save = "C:\setups\studio.xml";       Command.Load = "C:\setups\studio.xml";
    Command.SaveGrid = "C:\setups\grid.xml";     Command.LoadGrid = "C:\setups\grid.xml";
    Command.ResetGrid;   Command.Reset;
    Undo;   Redo;
