"use client";

import { useEffect, useMemo, useState } from "react";
import { Dialog, DialogContent } from "@/components/silicon-ui/dialog/dialog";
import { PeoplePicker } from "@/components/people/people";
import { Input } from "@/components/silicon-ui/input/input";
import { Select } from "@/components/silicon-ui/select/select";
import { Checkbox } from "@/components/silicon-ui/checkbox/checkbox";
import { Button } from "@/components/silicon-ui/button/button";
import { api } from "@/lib/client/api";
import { useSavedNumberFormats } from "@/lib/client/number-formats";
import { ApiError } from "@/lib/errors";
import { notify } from "@/lib/notify";
import type { CellControl, Value } from "@/lib/calc/types";
import { currencyFormat, DATE_FORMATS } from "@/lib/sheet/number-formats";
import { useEditor } from "./editor-context";
import styles from "./formatting.module.css";

export type FormatDialogKind = "number" | "date" | "currency" | "checkbox" | "dropdown" | "person" | "file" | "text";
const TITLES: Record<FormatDialogKind, string> = { text: "Text appearance", person: "Person chip", file: "File chip", number: "Custom number format", date: "Custom date and time", currency: "Custom currency", checkbox: "Checkbox values", dropdown: "Dropdown options" };

export function FormatDialog({ kind, onClose }: { kind: FormatDialogKind; onClose: () => void }) {
  const { controller, me } = useEditor();
  const library = useSavedNumberFormats(me?.uuid ?? null);
  const current = controller.activeStyle();
  const control = current.control;
  const [code, setCode] = useState(current.num_fmt ?? (kind === "date" ? "d mmm yyyy" : "#,##0.00"));
  const [currency, setCurrency] = useState("USD");
  const [decimals, setDecimals] = useState("2");
  const [display, setDisplay] = useState<"symbol" | "code">("symbol");
  const [accounting, setAccounting] = useState(false);
  const [custom, setCustom] = useState(control?.kind === "checkbox" && control.checked !== undefined);
  const [checked, setChecked] = useState(control?.kind === "checkbox" ? control.checked ?? "Yes" : "Yes");
  const [unchecked, setUnchecked] = useState(control?.kind === "checkbox" ? control.unchecked ?? "No" : "No");
  const [options, setOptions] = useState(control?.kind === "dropdown" ? control.options.join("\n") : "Not started\nIn progress\nDone");
  const [font, setFont] = useState(current.font ?? "Paper Mono");
  const [size, setSize] = useState(String(current.font_size ?? 10));
  const [angle, setAngle] = useState(String(current.rotation === 255 ? 0 : current.rotation ?? 0));
  const [chipValue, setChipValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [previewError, setPreviewError] = useState("");
  const [preview, setPreview] = useState<{ text: string; color?: string; format: string; sampleKey: string } | null>(null);
  const [savedId, setSavedId] = useState<string | null>(null);
  const [formatName, setFormatName] = useState("");
  const [saveForReuse, setSaveForReuse] = useState(false);
  const currencies = useMemo(() => {
    const names = new Intl.DisplayNames("en", { type: "currency" });
    return Intl.supportedValuesOf("currency").map(value => ({ value, label: `${value} · ${names.of(value) ?? value}` }));
  }, []);
  const format = kind === "currency" ? currencyFormat(currency, Number(decimals), display, accounting) : code;
  const isFormat = kind === "number" || kind === "date" || kind === "currency";
  const active = controller.selection.active;
  const pending = controller.data?.pendingAt(active.row, active.col)?.input;
  const actual = pending !== undefined && pending.trim() && Number.isFinite(Number(pending)) ? { t: "number" as const, v: Number(pending) } : controller.data?.get(active.row, active.col)?.v;
  const sample: Value = actual && actual.t !== "empty" ? actual : { t: "number", v: kind === "date" ? 46320.58691 : 1234567.89 };
  const sampleKey = JSON.stringify(sample);
  const currentPreview = preview?.format === format && preview.sampleKey === sampleKey ? preview : null;
  useEffect(() => {
    if (!isFormat) return;
    const abort = new AbortController();
    const timer = setTimeout(() => {
      void api.post<{ text: string; color?: string }>("/v1/formats/preview", { value: JSON.parse(sampleKey), code: format }, { signal: abort.signal })
        .then(result => { if (!abort.signal.aborted) { setPreview({ ...result, format, sampleKey }); setPreviewError(""); } })
        .catch(() => { if (!abort.signal.aborted) { setPreview(null); setPreviewError("Could not load the preview. Try again."); } });
    }, 150);
    return () => { clearTimeout(timer); abort.abort(); };
  }, [isFormat, format, sampleKey]);
  const apply = async (saveOnly = false) => {
    if (busy) return;
    setError("");
    if (isFormat && saveForReuse && !formatName.trim()) { setError("Give this format a name to save it."); return; }
    if (isFormat && saveForReuse && !format.trim()) { setError("Enter a format to save."); return; }
    let rule: CellControl | undefined;
    if (kind === "person" || kind === "file") {
      if (kind === "file" && chipValue && !/^(https?:\/\/|\/s\/)/i.test(chipValue)) { setError("Use an http or https file link, or a Calc sheet link."); return; }
      rule = { kind };
    }
    if (kind === "checkbox") {
      if (custom && checked === unchecked) { setError("Use different checked and unchecked values."); return; }
      rule = { kind: "checkbox", ...(custom ? { checked, unchecked } : {}) };
    }
    if (kind === "dropdown") {
      const values = [...new Set(options.split("\n").map(value => value.trim()).filter(Boolean))];
      if (!values.length || values.length > 100 || values.some(value => value.length > 256)) { setError("Add 1 to 100 options, each up to 256 characters."); return; }
      rule = { kind: "dropdown", options: values };
    }
    if (kind === "text" && (!Number.isInteger(Number(size)) || Number(size) < 1 || Number(size) > 400 || !Number.isInteger(Number(angle)) || Number(angle) < -90 || Number(angle) > 90)) {setError("Use a font size from 1 to 400 and an angle from −90 to 90."); return;}
    setBusy(true);
    if (isFormat && saveForReuse) {
      try {
        const saved = await library.save({ ...(savedId ? { id: savedId } : {}), name: formatName, code: format });
        setSavedId(saved.id);
        if (saveOnly) { setBusy(false); notify.success("Format saved", "Available in Saved formats across your Calc sheets."); return; }
      } catch (failure) { setBusy(false); setError(ApiError.from(failure).message); return; }
    }
    const ok = kind === "text" ? await controller.send([{type:"style",tab:controller.activeTab,range:controller.apiRange(),patch:{font:font === "Paper Mono" ? null : font.trim(),font_size:Number(size),rotation:Number(angle)}}]) : rule ? await controller.setCellControl(rule) : await controller.send([{ type: "style", tab: controller.activeTab, range: controller.apiRange(), patch: { num_fmt: format || null } }]);
    setBusy(false);
    if (ok && chipValue) controller.setControlValue(active.row, active.col, chipValue);
    if (ok) onClose();
  };
  const removeSaved = async () => {
    const saved = library.formats.find(item => item.id === savedId);
    if (!saved) return;
    setBusy(true); setError("");
    try {
      await library.remove(saved.id);
      setSavedId(null); setSaveForReuse(false); setFormatName("");
      notify.toast({ type: "info", title: "Saved format removed", description: "Cells already using it keep their format.", action: { label: "Undo", onClick: () => { void library.save({ name: saved.name, code: saved.code }).catch(failure => notify.error(failure, "Could not restore the format")); } } });
    } catch (failure) { setError(ApiError.from(failure).message); }
    finally { setBusy(false); }
  };
  return <Dialog open onOpenChange={open => { if (!open) onClose(); }}>
    <DialogContent title={TITLES[kind]} description={`Apply to ${controller.apiRange()}`} onCloseAutoFocus={event => { event.preventDefault(); if (!(document.activeElement instanceof HTMLInputElement) && !(document.activeElement instanceof HTMLTextAreaElement)) controller.focusGrid?.(); }}>
      <form className={styles.form} onSubmit={event => { event.preventDefault(); void apply(); }}>
        {kind === "text" ? <><Input label="Font family" value={font} maxLength={100} onChange={e=>setFont(e.target.value)}/><p className={styles.hint}>Paper Mono is included. Other fonts use those available on this device.</p><div className={styles.row}><Input label="Font size" type="number" min={1} max={400} value={size} onChange={e=>setSize(e.target.value)}/><Input label="Rotation (degrees)" type="number" min={-90} max={90} value={angle} onChange={e=>setAngle(e.target.value)}/></div></> : null}
        {kind === "person" || kind === "file" ? <>{kind === "person" ? <PeoplePicker label="Email or account ID (optional)" value={chipValue} onChange={setChipValue} /> : <Input label="File URL (optional)" value={chipValue} onChange={e => setChipValue(e.target.value)} />}<p className={styles.hint}>Existing cell values become chips. Edit their values in the formula bar.</p></> : null}
        {kind === "currency" ? <>
          <Select label="Currency" value={currency} onValueChange={setCurrency} options={currencies} />
          <div className={styles.row}>
            <Select label="Decimal places" value={decimals} onValueChange={setDecimals} options={Array.from({ length: 11 }, (_, n) => ({ value: String(n), label: String(n) }))} />
            <Select label="Display" value={display} onValueChange={value => setDisplay(value as "symbol" | "code")} options={[{ value: "symbol", label: "Symbol" }, { value: "code", label: "Currency code" }]} />
          </div>
          <Checkbox label="Accounting style" checked={accounting} onCheckedChange={value => setAccounting(value === true)} />
        </> : null}
        {kind === "number" || kind === "date" ? <>
          {kind === "number" ? <>
            <Select label="Saved format" value={savedId ?? "new"} onValueChange={id => {
              const saved = library.formats.find(item => item.id === id);
              setSavedId(saved?.id ?? null); setFormatName(saved?.name ?? ""); setSaveForReuse(!!saved); setError("");
              if (saved) setCode(saved.code);
            }} options={[{ value: "new", label: "New format" }, ...library.formats.map(item => ({ value: item.id, label: item.name }))]} />
            {library.isError ? <p className={styles.error} role="alert">Could not load saved formats. <Button type="button" variant="ghost" size="xs" onClick={() => void library.refetch()}>Retry</Button></p> : null}
          </> : null}
          {kind === "date" ? <Select label="Date and time style" value={DATE_FORMATS.includes(code) ? code : "custom"} onValueChange={value => { if (value !== "custom") setCode(value); }} options={[...DATE_FORMATS.map(value => ({ value, label: value })), { value: "custom", label: "Custom" }]} /> : null}
          <Input label="Format" value={code} maxLength={512} onChange={event => setCode(event.target.value)} placeholder={kind === "date" ? "d mmm yyyy" : '#,##0.00;[Red](#,##0.00);"–"'} />
          {kind === "number" ? <p className={styles.hint}>Use <code>#,##,##0.00</code> for Indian grouping or <code>#,##0.00</code> for western grouping. Separate positive, negative, zero and text formats with semicolons; put labels in quotes.</p> : null}
        </> : null}
        {isFormat ? <>
          <div className={styles.preview} data-sq="surface"><span>Preview</span><output aria-live="polite" style={{ color: currentPreview?.color ?? undefined }}>{currentPreview?.text ?? "…"}</output></div>
          {previewError ? <p role="alert" className={styles.error}>{previewError}</p> : null}
          <Checkbox label="Save for reuse across my sheets" checked={saveForReuse} onCheckedChange={value => setSaveForReuse(value === true)} />
          {saveForReuse ? <><Input label="Format name" value={formatName} maxLength={80} onChange={event => setFormatName(event.target.value)} placeholder="For example, Indian revenue" /><p className={styles.hint}>Saved to your account. Editing or removing a saved format leaves existing cells unchanged.</p></> : null}
          {savedId ? <Button type="button" variant="ghost" disabled={busy} onClick={() => void removeSaved()}>Delete saved format</Button> : null}
        </> : null}
        {kind === "checkbox" ? <>
          <Checkbox label="Use custom cell values" checked={custom} onCheckedChange={value => setCustom(value === true)} />
          {custom ? <div className={styles.row}><Input label="Checked" value={checked} maxLength={256} onChange={event => setChecked(event.target.value)} /><Input label="Unchecked" value={unchecked} maxLength={256} onChange={event => setUnchecked(event.target.value)} /></div> : <p className={styles.hint}>Checked cells are TRUE. Unchecked cells are FALSE.</p>}
        </> : null}
        {kind === "dropdown" ? <label className={styles.optionsLabel}>Options, one per line<textarea className={styles.options} data-sq="surface" value={options} onChange={event => setOptions(event.target.value)} rows={6} maxLength={25700} /></label> : null}
        {error ? <p role="alert" className={styles.error}>{error}</p> : null}
        <div className={styles.actions}><Button type="button" variant="ghost" disabled={busy} onClick={onClose}>Cancel</Button>{isFormat && saveForReuse ? <Button type="button" variant="secondary" disabled={busy} onClick={() => void apply(true)}>Save format</Button> : null}<Button type="submit" loading={busy}>{isFormat && saveForReuse ? "Save and apply" : "Apply"}</Button></div>
      </form>
    </DialogContent>
  </Dialog>;
}
