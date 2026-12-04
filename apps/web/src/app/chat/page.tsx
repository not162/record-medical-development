"use client";

import PersonAvatar from "@/components/PersonAvatar";
import React, { useState, useEffect, useCallback, useSyncExternalStore } from "react";
import { useRouter } from "next/navigation";

const emptySubscribe = () => () => {};

function useMounted() {
  return useSyncExternalStore(
    emptySubscribe,
    () => true,
    () => false
  );
}
import { 
  Send, User as UserIcon,
  ThumbsUp, ThumbsDown, FileText,
  Activity, Plus, MessageSquare, ExternalLink, X,
  History, ShieldCheck, Stethoscope,
  Trash2, Shield, Lock, FileCheck,
  Database, Pin, Download, Zap, Brain, Loader2
} from "lucide-react";
import { useAuth } from "@/lib/auth-context";
import { isAdminRole } from "@/lib/roles";
import { api, API_BASE_URL, getToken } from "@/lib/api";
import { getChatTier } from "@/lib/chat/tiers";

export interface PatientMemoryItem {
  id: string;
  category: string;
  memory_key: string;
  content: string;
  source_session_id: string | null;
  is_pinned: boolean;
  is_active: boolean;
  hit_count: number;
  created_at: string | null;
  updated_at: string | null;
}

interface Citation {
  chunk_id: string;
  doc_id?: string;
  department?: string;
  title?: string;
  relevance_score?: number;
  dataset_id?: string;
  source_file?: string;
  approval_status?: string;
  content_excerpt?: string;
  checksum?: string;
}

export interface ScanningDeteksiBahasa {
  query_original?: string;
  language_detection?: {
    source_language_code?: string;
    source_language_label?: string;
    latency_ms?: number;
    confidence?: number;
  };
  bpe_tokens?: string[];
  target_steering_token?: string;
  steered_sequence?: string[];
  scanning_result?: {
    bahasa_awam?: string;
    bahasa_medis_klinis?: string;
    icd10_code?: string;
    urgensi_triase?: string;
    departemen_rekomendasi?: string;
  };
  beam_search?: {
    beam_width?: number;
    top_candidates?: Array<{
      candidate: string;
      probability: number;
      icd10?: string;
    }>;
  };
}

interface Message {
  id: string;
  sender: "user" | "assistant";
  content: string;
  department?: string;
  safetyAlert?: boolean;
  citations?: Citation[];
  feedback?: "LIKE" | "DISLIKE" | null;
  feedbackScore?: number;
  modelUsed?: string;
  timestamp: string;
  scanningDeteksiBahasa?: ScanningDeteksiBahasa | null;
}

interface SessionItem {
  id: string;
  title: string;
  updated_at: string;
  message_count: number;
}

interface ApiSessionMessage {
  id: string;
  sender_role: "user" | "assistant";
  content: string;
  triage_department?: string;
  safety_alert?: boolean;
  citations?: Citation[];
  created_at: string;
  scanning_deteksi_bahasa?: ScanningDeteksiBahasa | null;
}

/**
 * Komponen pemformatan teks klinis untuk pasien:
 * Menghilangkan simbol teknis (*, '', ##, ###) dan merender judul, list, dan penekanan secara bersih.
 */
type MdItem = { type: "line"; line: string } | { type: "table"; header: string[]; rows: string[][] };

function splitTableRow(line: string): string[] {
  return line.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
}

function isTableSeparator(line: string): boolean {
  return /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/.test(line) && line.includes("-");
}

/** Mengelompokkan baris tabel markdown (| a | b |) agar tampil sebagai tabel rapi, bukan garis dan simbol. */
function groupTables(lines: string[]): MdItem[] {
  const items: MdItem[] = [];
  let i = 0;
  while (i < lines.length) {
    const cur = lines[i].trim();
    if (cur.startsWith("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
      const header = splitTableRow(cur);
      const rows: string[][] = [];
      i += 2;
      while (i < lines.length && lines[i].trim().startsWith("|")) {
        rows.push(splitTableRow(lines[i]));
        i++;
      }
      items.push({ type: "table", header, rows });
    } else {
      items.push({ type: "line", line: lines[i] });
      i++;
    }
  }
  return items;
}

function SimpleTable({ header, rows }: { header: string[]; rows: string[][] }) {
  return (
    <div className="overflow-x-auto my-2 rounded-lg border border-slate-200">
      <table className="w-full text-xs sm:text-sm text-left">
        <thead className="bg-cyan-50 text-cyan-950">
          <tr>
            {header.map((h, i) => (
              <th key={i} className="px-3 py-2 font-semibold border-b border-slate-200">{renderFormattedInline(h)}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r, ri) => (
            <tr key={ri} className={ri % 2 ? "bg-slate-50" : "bg-white"}>
              {header.map((_, ci) => (
                <td key={ci} className="px-3 py-2 align-top text-slate-700 border-b border-slate-100">
                  {renderFormattedInline(r[ci] ?? "")}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function CleanClinicalMarkdown({ content }: { content: string; isAdmin?: boolean }) {
  if (!content) return null;

  const lines = content.split("\n");

  return (
    <div className="space-y-2 text-xs sm:text-sm text-slate-800 leading-relaxed">
      {groupTables(lines).map((item, idx) => {
        if (item.type === "table") {
          return <SimpleTable key={idx} header={item.header} rows={item.rows} />;
        }
        const line = item.line;
        const trimmed = line.trim();
        if (!trimmed) {
          return <div key={idx} className="h-1.5" />;
        }

        // 1. Heading check (###, ##, #)
        if (trimmed.startsWith("#")) {
          const cleanHeading = trimmed.replace(/^#+\s*/, "").replace(/[*'"]/g, "").trim();
          return (
            <h4 key={idx} className="font-bold text-slate-900 text-xs sm:text-sm pt-2 pb-0.5 border-b border-slate-100 flex items-center gap-1.5 text-cyan-950">
              <span className="w-1.5 h-1.5 rounded-full bg-cyan-600 shrink-0"></span>
              <span>{cleanHeading}</span>
            </h4>
          );
        }

        // 2. List item check (*, -, •)
        if (trimmed.startsWith("* ") || trimmed.startsWith("- ") || trimmed.startsWith("• ")) {
          const innerText = trimmed.replace(/^(\*|-|•)\s+/, "");
          return (
            <div key={idx} className="flex items-start gap-2 pl-1.5 my-1 text-slate-700">
              <span className="w-1.5 h-1.5 rounded-full bg-cyan-600 mt-1.5 shrink-0"></span>
              <span className="flex-1">{renderFormattedInline(innerText)}</span>
            </div>
          );
        }

        // 3. Regular paragraph
        return (
          <p key={idx} className="text-slate-700">
            {renderFormattedInline(trimmed)}
          </p>
        );
      })}
    </div>
  );
}

function renderFormattedInline(text: string): React.ReactNode {
  const parts = text.split(/(\*\*[^*]+\*\*|__[^_]+__)/g);

  return parts.map((part, i) => {
    if ((part.startsWith("**") && part.endsWith("**")) || (part.startsWith("__") && part.endsWith("__"))) {
      const cleanBold = part.slice(2, -2).replace(/[*'"]/g, "").trim();
      return <strong key={i} className="font-semibold text-slate-900">{cleanBold}</strong>;
    }
    const cleanText = part
      .replace(/[*#]/g, "")
      .replace(/''/g, '"')
      .replace(/\s{2,}/g, " ");
    return cleanText;
  });
}

export default function ChatPage() {
  const { role: userRole, isLoading: authLoading } = useAuth();
  const { user } = useAuth();
  const currentTier = getChatTier(user);
  const [guestConsentDismissed, setGuestConsentDismissed] = useState(false);
  const [showUpgradeModal, setShowUpgradeModal] = useState(false);
  const [isUpgrading, setIsUpgrading] = useState(false);

  const pageRouter = useRouter();

  // Strict separation: Administrator dilarang keras masuk ke ruang konsultasi pasien (UU PDP No. 27/2022)
  useEffect(() => {
    if (isAdminRole(userRole)) {
      pageRouter.replace("/admin/dashboard");
    }
  }, [userRole, pageRouter]);

  const mounted = useMounted();
  const { role } = useAuth();
  const isAdmin = isAdminRole(role);
  const isEffectiveAdmin = mounted && isAdmin;

  const [sessions, setSessions] = useState<SessionItem[]>([]);
  const [currentSessionId, setCurrentSessionId] = useState<string | null>(null);
  const [isHistoryDrawerOpen, setIsHistoryDrawerOpen] = useState(false);
  const [messages, setMessages] = useState<Message[]>([]);
  const [inputQuery, setInputQuery] = useState("");

  // Teks dari halaman lain (mis. "Tanyakan ke asisten" di Tips Hidup Sehat) diisikan ke kotak pesan, tidak terkirim otomatis.
  useEffect(() => {
    try {
      const prefill = sessionStorage.getItem("chat_prefill");
      if (prefill) {
        sessionStorage.removeItem("chat_prefill");
        // eslint-disable-next-line react-hooks/set-state-in-effect -- sekali saat mount dari sessionStorage
        setInputQuery(prefill);
      }
    } catch {
      // storage diblokir
    }
  }, []);
  const [hasMoreMessages, setHasMoreMessages] = useState(false);
  const [nextMessageCursor, setNextMessageCursor] = useState<string | null>(null);
  const [totalSessionMessages, setTotalSessionMessages] = useState<number>(0);
  const [loadingOlderMessages, setLoadingOlderMessages] = useState(false);
  const [isGenerating, setIsGenerating] = useState(false);
  const [loadingStage, setLoadingStage] = useState<string>("Memproses keluhan...");
  const [reasoningMode, setReasoningMode] = useState<"thinking" | "fast">("thinking");
  const [selectedCitation, setSelectedCitation] = useState<Citation | null>(null);
  const [showConsentModal, setShowConsentModal] = useState(false);

  // Cross-Session Patient Memory Management (manage memory agar agent mengingat sesi sebelumnya)
  const [memories, setMemories] = useState<PatientMemoryItem[]>([]);
  const [memoryStyle, setMemoryStyle] = useState<string>("Adaptif Seimbang");
  const [rlhfFeedbackCount, setRlhfFeedbackCount] = useState<number>(0);
  const [showMemoryModal, setShowMemoryModal] = useState(false);
  const [newMemoryCategory, setNewMemoryCategory] = useState<string>("riwayat");
  const [newMemoryText, setNewMemoryText] = useState<string>("");
  const [isSavingMemory, setIsSavingMemory] = useState(false);

  // RLHF Feedback State (Modal koreksi respon jika unlike)
  const [feedbackModalOpen, setFeedbackModalOpen] = useState(false);
  const [feedbackMsgId, setFeedbackMsgId] = useState<string | null>(null);
  const [feedbackCategory, setFeedbackCategory] = useState<string>("Bahasa terlalu rumit / teknis");
  const [feedbackNotes, setFeedbackNotes] = useState<string>("");
  const [isSubmittingFeedback, setIsSubmittingFeedback] = useState(false);

  const refreshMemories = useCallback(async () => {
    if (isAdminRole(userRole)) return;
    const token = getToken();
    if (!token) return;
    try {
      const data = await api.chat.memory.list();
      setMemories(data.items || []);
      if (data.personalization) {
        setMemoryStyle(data.personalization.preferred_style || "Adaptif Seimbang");
        setRlhfFeedbackCount(data.personalization.rlhf_feedback_count || 0);
      }
    } catch {
      // non-blocking memory refresh
    }
  }, [userRole]);

  const handleDownloadSummary = () => {
    let summaryText = `RINGKASAN PERCAKAPAN - RSUKT\n`;
    summaryText += `Data ini bersifat rahasia dan hanya untuk Anda.\n`;
    summaryText += `Tanggal Unduh: ${new Date().toLocaleString("id-ID")}\n`;
    summaryText += `ID Sesi: ${currentSessionId || "N/A"}\n`;
    summaryText += `Mode Penalaran: ${reasoningMode.toUpperCase()}\n`;
    summaryText += `============================================================\n\n`;
    messages.forEach((m, idx) => {
      summaryText += `[${idx + 1}] [${m.sender.toUpperCase()}] ${m.timestamp}\n`;
      summaryText += `${m.content}\n\n`;
    });
    summaryText += `============================================================\n`;
    summaryText += `CATATAN SARAN:\n`;
    summaryText += `Hasil konsultasi AI di atas adalah Clinical Decision Support System (CDSS) dan bukan diagnosis definitif. Pasien wajib menjalani evaluasi tatap muka oleh dokter ber-SIP di poliklinik rawat jalan RSUKT atau IGD 119.\n`;

    const blob = new Blob([summaryText], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `Resume_RME_RSUKT_${Date.now()}.txt`;
    a.click();
    URL.revokeObjectURL(url);
  };

  useEffect(() => {
    if (authLoading || isAdminRole(userRole)) return;
    const token = getToken();
    if (!token) return;
    let ignore = false;
    void api.chat.memory
      .list()
      .then((data) => {
        if (ignore) return;
        setMemories(data.items || []);
        if (data.personalization) {
          setMemoryStyle(data.personalization.preferred_style || "Adaptif Seimbang");
          setRlhfFeedbackCount(data.personalization.rlhf_feedback_count || 0);
        }
      })
      .catch(() => {
        // non-blocking memory refresh
      });
    return () => {
      ignore = true;
    };
  }, [authLoading, userRole]);

  const handleSaveManualMemory = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newMemoryText.trim() || isSavingMemory) return;
    setIsSavingMemory(true);
    try {
      await api.chat.memory.create({
        category: newMemoryCategory,
        content: newMemoryText.trim(),
        is_pinned: true,
      });
      setNewMemoryText("");
      await refreshMemories();
    } catch {
      alert("Gagal menyimpan catatan memori.");
    } finally {
      setIsSavingMemory(false);
    }
  };

  const handleToggleMemoryPin = async (item: PatientMemoryItem) => {
    setMemories((prev) => prev.map((m) => (m.id === item.id ? { ...m, is_pinned: !m.is_pinned } : m)));
    try {
      await api.chat.memory.update(item.id, { is_pinned: !item.is_pinned });
    } catch {
      refreshMemories();
    }
  };

  const handleToggleMemoryActive = async (item: PatientMemoryItem) => {
    setMemories((prev) => prev.map((m) => (m.id === item.id ? { ...m, is_active: !m.is_active } : m)));
    try {
      await api.chat.memory.update(item.id, { is_active: !item.is_active });
    } catch {
      refreshMemories();
    }
  };

  const handleDeleteMemory = async (memoryId: string) => {
    setMemories((prev) => prev.filter((m) => m.id !== memoryId));
    try {
      await api.chat.memory.remove(memoryId);
    } catch {
      refreshMemories();
    }
  };

  const handleClearMemories = async () => {
    if (!confirm("Hapus seluruh catatan memori lintas sesi Anda?")) return;
    setMemories([]);
    try {
      await api.chat.memory.clearAll();
    } catch {
      refreshMemories();
    }
  };

  const createNewSession = useCallback(async () => {
    const token = getToken();
    if (!token) {
      setCurrentSessionId(null);
      setMessages([]);
      setHasMoreMessages(false);
      setNextMessageCursor(null);
      setTotalSessionMessages(0);
      setIsHistoryDrawerOpen(false);
      return;
    }
    try {
      const res = await fetch(`${API_BASE_URL}/chat/sessions`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`
        },
        body: JSON.stringify({ title: "Percakapan Baru" })
      });
      if (res.ok) {
        const newSess = await res.json();
        setCurrentSessionId(newSess.id);
        // Kembalikan tepat ke tampilan kartu awal bersih ("Asisten Kesehatan AI RSUKT")
        setMessages([]);
        setHasMoreMessages(false);
        setNextMessageCursor(null);
        setTotalSessionMessages(0);
        setSessions((prev) => [
          {
            id: newSess.id,
            title: newSess.title || "Percakapan Baru",
            updated_at: newSess.updated_at || new Date().toISOString(),
            message_count: 0,
          },
          ...prev.filter((s) => s.id !== newSess.id),
        ]);
        setIsHistoryDrawerOpen(false);
      }
    } catch {
      // offline fallback
    }
  }, []);

  const handleDeleteSession = async (sessId: string) => {
    if (!confirm("Hapus percakapan ini? Memori penting pasien tetap tersimpan agar sesi baru tetap mengingat keluhan Anda.")) return;
    const token = getToken();
    if (!token) return;
    try {
      const res = await fetch(`${API_BASE_URL}/chat/sessions/${sessId}`, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${token}` }
      });
      if (res.ok) {
        setSessions((prev) => prev.filter((s) => s.id !== sessId));
        if (currentSessionId === sessId) {
          await createNewSession();
        }
        refreshMemories();
      }
    } catch {
      // offline fallback
    }
  };

  const loadSession = useCallback(async (sessId: string) => {
    const token = getToken();
    if (!token) return;
    try {
      const res = await fetch(`${API_BASE_URL}/chat/sessions/${sessId}?limit=20`, {
        headers: { Authorization: `Bearer ${token}` }
      });
      if (res.ok) {
        const data = await res.json();
        setCurrentSessionId(data.id);
        setHasMoreMessages(Boolean(data.has_more));
        setNextMessageCursor(data.next_cursor || null);
        setTotalSessionMessages(Number(data.total_messages || (data.messages ? data.messages.length : 0)));

        if (data.messages && data.messages.length > 0) {
          const formatted: Message[] = data.messages.map((m: ApiSessionMessage) => ({
            id: m.id,
            sender: m.sender_role,
            content: m.content,
            department: m.triage_department || "Umum",
            safetyAlert: m.safety_alert,
            citations: m.citations || [],
            timestamp: new Date(m.created_at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
            scanningDeteksiBahasa: null,
          }));
          setMessages(formatted);
        } else {
          setMessages([]);
        }
      }
    } catch {
      // offline fallback
    }
  }, []);

  const loadOlderMessages = async () => {
    if (!currentSessionId || !nextMessageCursor || loadingOlderMessages) return;
    const token = getToken();
    if (!token) return;

    setLoadingOlderMessages(true);
    try {
      const res = await fetch(
        `${API_BASE_URL}/chat/sessions/${currentSessionId}?limit=20&before=${encodeURIComponent(nextMessageCursor)}`,
        { headers: { Authorization: `Bearer ${token}` } }
      );
      if (res.ok) {
        const data = await res.json();
        setHasMoreMessages(Boolean(data.has_more));
        setNextMessageCursor(data.next_cursor || null);

        if (data.messages && data.messages.length > 0) {
          const formatted: Message[] = data.messages.map((m: ApiSessionMessage) => ({
            id: m.id,
            sender: m.sender_role,
            content: m.content,
            department: m.triage_department || "Umum",
            safetyAlert: m.safety_alert,
            citations: m.citations || [],
            timestamp: new Date(m.created_at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
            scanningDeteksiBahasa: null,
          }));
          setMessages((prev) => [...formatted, ...prev]);
        }
      }
    } catch (err) {
      console.error("Failed to load older messages:", err);
    } finally {
      setLoadingOlderMessages(false);
    }
  };

  // Load user sessions on mount
  const fetchSessions = useCallback(async () => {
    const token = getToken();
    if (!token) return;
    try {
      const res = await fetch(`${API_BASE_URL}/chat/sessions?limit=20`, {
        headers: { Authorization: `Bearer ${token}` }
      });
      if (res.ok) {
        const data = await res.json();
        const items = Array.isArray(data) ? data : (data.items || []);
        setSessions(items);
        if (items.length > 0 && !currentSessionId) {
          loadSession(items[0].id);
        }
      }
    } catch {
      // offline fallback
    }
  }, [currentSessionId, loadSession]);

  useEffect(() => {
    let ignore = false;
    const run = async () => {
      if (authLoading || isAdminRole(userRole)) return;
      const token = getToken();
      if (!token) return;
      try {
        const res = await fetch(`${API_BASE_URL}/chat/sessions`, {
          headers: { Authorization: `Bearer ${token}` }
        });
        if (res.ok && !ignore) {
          const data = await res.json();
          const items = Array.isArray(data) ? data : (data.items || []);
          setSessions(items);
          if (items.length > 0) {
            loadSession(items[0].id);
          }
        }
      } catch {
        // offline fallback
      }
    };
    run();
    return () => {
      ignore = true;
    };
  }, [loadSession, authLoading, userRole]);

  // Sinkronisasi event tombol "Percakapan Baru" / "Sesi Baru" dari sidebar layout
  useEffect(() => {
    const onNew = () => {
      void createNewSession();
    };
    window.addEventListener("rsukt:new-session", onNew);
    return () => window.removeEventListener("rsukt:new-session", onNew);
  }, [createNewSession]);

  const handleSendMessage = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!inputQuery.trim() || isGenerating) return;

    const query = inputQuery.trim();
    setInputQuery("");
    setLoadingStage("Memeriksa memori & triase...");

    let activeSessId = currentSessionId;
    const token = getToken();

    if (!activeSessId && token) {
      try {
        const sRes = await fetch(`${API_BASE_URL}/chat/sessions`, {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${token}`
          },
          body: JSON.stringify({ title: query.slice(0, 40) })
        });
        if (sRes.ok) {
          const sData = await sRes.json();
          activeSessId = sData.id;
          setCurrentSessionId(activeSessId);
        }
      } catch {
        // continue
      }
    }

    // Guest fallback session id
    if (!activeSessId) {
      activeSessId = `guest-session-${Date.now()}`;
    }

    const tempUserMsg: Message = {
      id: `user-${Date.now()}`,
      sender: "user",
      content: query,
      timestamp: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
    };

    setMessages((prev) => [...prev, tempUserMsg]);
    setIsGenerating(true);

    const streamMsgId = `asst-stream-${Date.now()}`;
    const initialStreamMsg: Message = {
      id: streamMsgId,
      sender: "assistant",
      content: "",
      department: "Umum",
      timestamp: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
    };
    setMessages((prev) => [...prev, initialStreamMsg]);

    try {
      if (activeSessId) {
        const headers: Record<string, string> = {
          "Content-Type": "application/json",
        };
        if (token) {
          headers["Authorization"] = `Bearer ${token}`;
        }

        const effectiveMode = token ? reasoningMode : "fast";

        // Respons Percakapan Real-Time (Server-Sent Events)
        setLoadingStage("Menyusun jawaban klinis...");
        const res = await fetch(`${API_BASE_URL}/chat/messages/stream`, {
          method: "POST",
          headers,
          credentials: "include",
          body: JSON.stringify({
            session_id: activeSessId,
            content: query,
            reasoning_mode: effectiveMode,
            model_size: effectiveMode === "thinking" ? "70b" : "8b"
          })
        });

        if (res.status === 429) {
          const errData = await res.json().catch(() => ({}));
          const lockedReply: Message = {
            id: `rate-${Date.now()}`,
            sender: "assistant",
            content: errData?.detail?.message || errData?.detail || "Permintaan terlalu cepat. Silakan tunggu beberapa detik lalu coba lagi.",
            department: "Sistem",
            safetyAlert: false,
            timestamp: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
          };
          setMessages((prev) => [...prev.filter((m) => m.id !== streamMsgId), lockedReply]);
          return;
        }

        if (res.ok && res.body) {
          const reader = res.body.getReader();
          const decoder = new TextDecoder("utf-8");
          let accumulatedContent = "";
          let buffer = "";

          while (true) {
            const { value, done } = await reader.read();
            if (done) break;

            buffer += decoder.decode(value, { stream: true });
            const lines = buffer.split("\n\n");
            buffer = lines.pop() || "";

            for (const line of lines) {
              const trimmed = line.trim();
              if (!trimmed.startsWith("data: ")) continue;
              try {
                const parsed = JSON.parse(trimmed.slice(6));

                if (parsed.type === "start" && parsed.scanning) {
                  setMessages((prev) =>
                    prev.map((m) =>
                      m.id === streamMsgId
                        ? { ...m, scanningDeteksiBahasa: parsed.scanning }
                        : m
                    )
                  );
                } else if (parsed.type === "token") {
                  accumulatedContent += parsed.token;
                  setMessages((prev) =>
                    prev.map((m) =>
                      m.id === streamMsgId
                        ? { ...m, content: accumulatedContent }
                        : m
                    )
                  );
                } else if (parsed.type === "done") {
                  const asst = parsed.assistant_message;
                  setMessages((prev) =>
                    prev.map((m) =>
                      m.id === streamMsgId
                        ? {
                            ...m,
                            id: asst.id,
                            content: asst.content,
                            department: asst.triage_department || "Umum",
                            safetyAlert: asst.safety_alert,
                            citations: asst.citations || [],
                            modelUsed: asst.model_used,
                            scanningDeteksiBahasa: asst.scanning_deteksi_bahasa || m.scanningDeteksiBahasa || null,
                          }
                        : m
                    )
                  );
                  if (token) {
                    fetchSessions();
                    refreshMemories();
                  }
                }
              } catch {
                // ignore incomplete json chunk
              }
            }
          }
        } else {
          // Fallback ke synchronous POST jika streaming tidak tersedia
          const syncRes = await fetch(`${API_BASE_URL}/chat/messages`, {
            method: "POST",
            headers,
            credentials: "include",
            body: JSON.stringify({
              session_id: activeSessId,
              content: query,
              reasoning_mode: effectiveMode
            })
          });

          if (syncRes.ok) {
            const data = await syncRes.json();
            const asst = data.assistant_message;
            setMessages((prev) =>
              prev.map((m) =>
                m.id === streamMsgId
                  ? {
                      ...m,
                      id: asst.id,
                      content: asst.content,
                      department: asst.triage_department || "Umum",
                      safetyAlert: asst.safety_alert,
                      citations: asst.citations || [],
                      modelUsed: asst.model_used,
                      timestamp: new Date(asst.created_at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
                      scanningDeteksiBahasa: asst.scanning_deteksi_bahasa || null,
                    }
                  : m
              )
            );
            if (token) {
              fetchSessions();
              refreshMemories();
            }
          } else {
            throw new Error("Gagal menerima respons dari server");
          }
        }
      } else {
        throw new Error("Sesi tidak aktif atau belum login");
      }
    } catch {
      // Local fallback
      const errorReply: Message = {
        id: `err-${Date.now()}`,
        sender: "assistant",
        content: "Halo! Saya asisten kesehatan AI RSUKT. Jika ada kendala jaringan, silakan muat ulang halaman atau cek koneksi internet Anda.",
        department: "Sistem",
        safetyAlert: false,
        timestamp: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
      };
      setMessages((prev) => [...prev.filter((m) => m.id !== streamMsgId), errorReply]);
    } finally {
      setIsGenerating(false);
    }
  };

  const handleFeedback = async (
    msgId: string,
    type: "LIKE" | "DISLIKE",
    category?: string,
    notes?: string
  ) => {
    const token = getToken();
    if (!token || !currentSessionId) return;

    try {
      const res = await fetch(`${API_BASE_URL}/chat/feedback`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${token}`
        },
        body: JSON.stringify({
          session_id: currentSessionId,
          message_id: msgId,
          feedback_type: type,
          improvement_category: category,
          notes: notes
        })
      });

      if (res.ok) {
        const data = await res.json();
        setMessages((prev) =>
          prev.map((msg) => {
            if (msg.id === msgId) {
              return { ...msg, feedback: type, feedbackScore: data.adjusted_score };
            }
            return msg;
          })
        );
        refreshMemories();
      }
    } catch {
      setMessages((prev) =>
        prev.map((msg) => (msg.id === msgId ? { ...msg, feedback: type } : msg))
      );
    }
  };

  const handleOpenDislikeModal = (msgId: string) => {
    setFeedbackMsgId(msgId);
    setFeedbackCategory("Bahasa terlalu rumit / teknis");
    setFeedbackNotes("");
    setFeedbackModalOpen(true);
  };

  const handleSubmitDislikeModal = async () => {
    if (!feedbackMsgId) return;
    setIsSubmittingFeedback(true);
    await handleFeedback(feedbackMsgId, "DISLIKE", feedbackCategory, feedbackNotes);
    setIsSubmittingFeedback(false);
    setFeedbackModalOpen(false);
  };

  const handleViewCitation = async (chunkId: string) => {
    const token = getToken();
    try {
      const res = await fetch(`${API_BASE_URL}/chat/citations/${chunkId}`, {
        headers: { Authorization: `Bearer ${token}` }
      });
      if (res.ok) {
        const data = await res.json();
        setSelectedCitation(data);
      }
    } catch {
      // ignore
    }
  };

  if (userRole === "ADMIN") {
    return null;
  }

  return (
    <div className="flex h-full w-full overflow-hidden bg-slate-50 relative">
      {/* Sessions Drawer for Desktop & Mobile Toggle */}
      <div 
        className={`${
          isHistoryDrawerOpen ? "flex" : "hidden xl:flex"
        } fixed xl:static inset-y-0 left-0 z-40 w-72 flex-col border-r border-slate-200 bg-white p-3 shrink-0 shadow-lg xl:shadow-2xs transition-all`}
      >
        <div className="flex items-center justify-between mb-3 pb-2 border-b border-slate-100 xl:border-none">
          <span className="text-xs font-bold text-slate-800 flex items-center gap-1.5">
            <History className="w-3.5 h-3.5 text-cyan-600" />
            Riwayat Percakapan
          </span>
          <button
            onClick={() => setIsHistoryDrawerOpen(false)}
            className="xl:hidden p-1 rounded-lg text-slate-400 hover:text-slate-600"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <button
          onClick={createNewSession}
          className="w-full py-2.5 px-3 rounded-xl btn-primary text-xs font-semibold flex items-center justify-center gap-2 transition-colors shadow-sm mb-3"
        >
          <Plus className="w-4 h-4" />
          <span>Percakapan Baru</span>
        </button>

        <div className="flex-1 overflow-y-auto space-y-1 pr-1">
          {sessions.map((sess) => (
            <div
              key={sess.id}
              className={`w-full p-2 rounded-xl text-xs transition-colors flex items-center justify-between group ${
                sess.id === currentSessionId
                  ? "bg-cyan-50 text-cyan-800 border border-cyan-200 shadow-2xs font-semibold"
                  : "text-slate-600 hover:bg-slate-100 hover:text-slate-900 border border-transparent"
              }`}
            >
              <button
                onClick={() => {
                  loadSession(sess.id);
                  setIsHistoryDrawerOpen(false);
                }}
                className="flex items-start gap-2.5 flex-1 min-w-0 text-left"
              >
                <MessageSquare className="w-3.5 h-3.5 mt-0.5 shrink-0 text-cyan-600" />
                <div className="flex-1 truncate">
                  <div className="font-medium truncate">{sess.title}</div>
                  <div className="text-[10px] text-slate-500 mt-0.5" suppressHydrationWarning>
                    {mounted ? new Date(sess.updated_at).toLocaleDateString("id-ID") : ""} • {sess.message_count} pesan
                  </div>
                </div>
              </button>

              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  handleDeleteSession(sess.id);
                }}
                className="opacity-70 sm:opacity-60 group-hover:opacity-100 p-1.5 rounded-lg text-slate-400 hover:text-red-600 hover:bg-red-50 transition shrink-0"
                title="Hapus percakapan"
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
            </div>
          ))}
          {sessions.length === 0 && (
            <div className="p-4 text-center text-xs text-slate-400">Belum ada riwayat sesi.</div>
          )}
        </div>
      </div>

      {/* Main Chat Workspace */}
      <div className="flex-1 flex flex-col h-full max-w-4xl w-full mx-auto p-3 sm:p-5 overflow-hidden">
        {/* Top Header Banner: tersusun rapi, seimbang & tanpa batas kuota harian */}
        <div className="mb-3 px-3 py-2 rounded-2xl bg-white border border-slate-200 shadow-xs flex flex-wrap items-center justify-between gap-2 text-xs text-slate-700">
          <div className="flex items-center gap-2 flex-wrap">
            <button
              type="button"
              onClick={() => setIsHistoryDrawerOpen(!isHistoryDrawerOpen)}
              className="xl:hidden p-1.5 rounded-lg text-slate-600 hover:bg-slate-100 border border-slate-200"
              title="Buka Riwayat Percakapan"
            >
              <History className="w-3.5 h-3.5 text-cyan-600" />
            </button>

            <div className="flex items-center gap-2 px-2.5 py-1 rounded-xl bg-cyan-50/70 border border-cyan-200 text-cyan-900 text-xs font-semibold">
              <Stethoscope className="w-3.5 h-3.5 text-cyan-700 shrink-0" />
              <span className="hidden sm:inline">Asisten AI Medis</span>
              <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full bg-emerald-100 text-emerald-800 text-[10px] font-medium">
                <span className="w-1.5 h-1.5 rounded-full bg-emerald-500 animate-pulse"></span>
                Terpandu
              </span>
            </div>

            <div className="flex items-center gap-1 bg-slate-100 p-0.5 rounded-xl border border-slate-200">
              <button
                type="button"
                onClick={() => setReasoningMode("thinking")}
                className={`px-2.5 py-1 rounded-lg text-[11px] font-semibold flex items-center gap-1.5 transition ${
                  reasoningMode === "thinking"
                    ? "bg-white text-indigo-700 shadow-2xs border border-indigo-200"
                    : "text-slate-600 hover:text-slate-900"
                }`}
                title="Thinking Mode"
              >
                <Brain className="w-3.5 h-3.5 text-indigo-600" />
                <span>Thinking Mode</span>
              </button>

              <button
                type="button"
                onClick={() => setReasoningMode("fast")}
                className={`px-2.5 py-1 rounded-lg text-[11px] font-semibold flex items-center gap-1.5 transition ${
                  reasoningMode === "fast"
                    ? "bg-white text-amber-700 shadow-2xs border border-amber-200"
                    : "text-slate-600 hover:text-slate-900"
                }`}
                title="Fast Mode"
              >
                <Zap className="w-3.5 h-3.5 text-amber-600" />
                <span>Fast Mode</span>
              </button>
            </div>
          </div>

          <div className="flex items-center gap-1.5 flex-wrap ml-auto">
            {currentTier.tier === "AUTHENTICATED" && (
              <button
                type="button"
                onClick={() => {
                  refreshMemories();
                  setShowMemoryModal(true);
                }}
                className="px-2.5 py-1 rounded-xl bg-cyan-50 hover:bg-cyan-100 border border-cyan-200 text-cyan-900 text-[11px] font-semibold flex items-center gap-1.5 transition"
                title="Kelola memori lintas sesi pasien"
              >
                <Database className="w-3.5 h-3.5 text-cyan-700" />
                <span>Memori ({memories.filter((m) => m.is_active).length})</span>
              </button>
            )}

            {messages.length > 0 && (
              <button
                type="button"
                onClick={handleDownloadSummary}
                className="px-2 py-1 rounded-xl bg-slate-100 hover:bg-slate-200 text-slate-700 text-[11px] font-semibold flex items-center gap-1 transition"
                title="Unduh ringkasan percakapan"
              >
                <Download className="w-3.5 h-3.5 text-slate-600" />
                <span className="hidden md:inline">Unduh</span>
              </button>
            )}

            {currentTier.tier === "GUEST" && messages.length > 1 && (
              <button
                type="button"
                onClick={() => setShowUpgradeModal(true)}
                className="px-2.5 py-1 rounded-xl btn-primary text-[11px] font-semibold flex items-center gap-1 transition"
                title="Simpan percakapan ke akun Anda"
              >
                <span>Simpan ke Akun</span>
              </button>
            )}

            <button
              type="button"
              onClick={() => setShowConsentModal(true)}
              className="px-2.5 py-1 rounded-xl bg-slate-100 hover:bg-slate-200 text-slate-700 text-[11px] font-semibold flex items-center gap-1 transition"
              title="Data Anda dilindungi"
            >
              <Shield className="w-3 h-3 text-cyan-600" />
              <span>Consent</span>
            </button>

            <span className="px-2.5 py-1 rounded-full bg-emerald-50 border border-emerald-200 text-emerald-800 text-[10px] font-semibold flex items-center gap-1">
              <ShieldCheck className="w-3.5 h-3.5 text-emerald-600 shrink-0" />
              <span className="hidden sm:inline">Terverifikasi RSUKT</span>
              <span className="text-[9px] text-emerald-600 font-normal hidden md:inline">| Aman</span>
            </span>
          </div>
        </div>

        {/* Messages List Area */}
        <div className="flex-1 overflow-y-auto space-y-4 pr-1 mb-3">
          {messages.length === 0 && (
            <div className="flex-1 flex flex-col items-center justify-center p-4 sm:p-6 text-center space-y-4 max-w-xl mx-auto my-auto animate-in fade-in duration-200">
              <div className="w-14 h-14 rounded-2xl bg-cyan-600 flex items-center justify-center text-white shadow-sm">
                <PersonAvatar className="w-9 h-9" />
              </div>
              <div className="space-y-1">
                <h3 className="text-base sm:text-lg font-bold text-slate-900">
                  Asisten Kesehatan AI RSUKT
                </h3>
                <p className="text-xs text-slate-500 leading-relaxed max-w-md">
                  Ceritakan keluhan Anda. Saya bantu mengenali tanda bahaya dan menunjukkan poli yang tepat.
                </p>
              </div>

              {/* Quick Clinical Anamnesis Chips */}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5 w-full pt-2 text-left">
                {[
                  {
                    title: "Nyeri Dada",
                    desc: "Nyeri dada menjalar ke lengan kiri, keringat dingin",
                    prompt: "Dada saya nyeri dan menjalar ke leher dan lengan kiri, disertai keringat dingin sejak 30 menit lalu.",
                    icon: Activity,
                    color: "border-red-200 bg-red-50/70 text-red-950 hover:bg-red-100/80",
                  },
                  {
                    title: "Sesak Napas",
                    desc: "Sesak napas, napas berbunyi, punya asma",
                    prompt: "Saya sesak napas dan napas berbunyi “ngik-ngik”. Saya punya riwayat asma.",
                    icon: Stethoscope,
                    color: "border-cyan-200 bg-cyan-50/70 text-cyan-950 hover:bg-cyan-100/80",
                  },
                  {
                    title: "Perut Perih",
                    desc: "Perut perih, dada panas, kembung",
                    prompt: "Ulu hati saya terasa perih seperti terbakar, makin parah setelah makan makanan asam, disertai mual dan kembung.",
                    icon: FileText,
                    color: "border-amber-200 bg-amber-50/70 text-amber-950 hover:bg-amber-100/80",
                  },
                  {
                    title: "Cek Keamanan Obat",
                    desc: "Keamanan obat untuk penderita asma",
                    prompt: "Saya punya asma. Apakah aman minum obat penyekat beta (beta-blocker)?",
                    icon: ShieldCheck,
                    color: "border-emerald-200 bg-emerald-50/70 text-emerald-950 hover:bg-emerald-100/80",
                  },
                ].map((item, idx) => (
                  <button
                    key={idx}
                    type="button"
                    onClick={() => setInputQuery(item.prompt)}
                    className={`p-3 rounded-2xl border transition-all text-xs flex flex-col gap-1 shadow-2xs ${item.color}`}
                  >
                    <span className="font-bold flex items-center gap-1.5 text-xs">
                      <item.icon className="w-3.5 h-3.5 shrink-0" />
                      {item.title}
                    </span>
                    <span className="text-[10px] opacity-80 line-clamp-2">{item.desc}</span>
                  </button>
                ))}
              </div>

              {/* Cross-Session Memory Summary Strip (muncul ringkas bila sudah ada memori aktif) */}
              {currentTier.tier === "AUTHENTICATED" && memories.filter((m) => m.is_active).length > 0 && (
                <button
                  type="button"
                  onClick={() => setShowMemoryModal(true)}
                  className="inline-flex items-center gap-2 px-3 py-1.5 rounded-full bg-cyan-50/80 hover:bg-cyan-100 border border-cyan-200 text-[11px] text-cyan-900 font-medium transition"
                >
                  <Database className="w-3.5 h-3.5 text-cyan-700" />
                  <span>
                    {memories.filter((m) => m.is_active).length} catatan memori dari sesi sebelumnya aktif • <strong>Kelola Memori</strong>
                  </span>
                </button>
              )}

              {/* Regulatory Trust Badge */}
              <div className="flex items-center justify-center gap-2 pt-2 text-[10px] text-slate-400">
                <Lock className="w-3 h-3 text-emerald-600" />
                <span>Percakapan Anda dijaga kerahasiaannya</span>
              </div>
            </div>
          )}
          {/* Pagination: Muat pesan riwayat sebelumnya */}
          {hasMoreMessages && (
            <div className="flex justify-center my-2">
              <button
                type="button"
                onClick={loadOlderMessages}
                disabled={loadingOlderMessages}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-xl bg-slate-100 hover:bg-slate-200 border border-slate-300 text-slate-700 text-xs font-semibold transition shadow-2xs disabled:opacity-50"
              >
                {loadingOlderMessages ? (
                  <>
                    <Loader2 className="w-3.5 h-3.5 animate-spin text-cyan-600" />
                    <span>Memuat riwayat sebelumnya...</span>
                  </>
                ) : (
                  <>
                    <History className="w-3.5 h-3.5 text-cyan-700" />
                    <span>
                      Muat pesan sebelumnya ({Math.max(0, totalSessionMessages - messages.length)} pesan lagi)
                    </span>
                  </>
                )}
              </button>
            </div>
          )}

          {messages.map((msg) => (
            <div
              key={msg.id}
              className={`flex gap-2 sm:gap-3 ${msg.sender === "user" ? "justify-end" : "justify-start"}`}
            >
              {msg.sender === "assistant" && (
                <div className="w-8 h-8 rounded-xl bg-cyan-600 flex items-center justify-center text-white shrink-0 shadow-sm mt-1">
                  <PersonAvatar className="w-6 h-6" />
                </div>
              )}

              <div className={`max-w-2xl w-full sm:w-auto space-y-2 ${msg.sender === "user" ? "items-end" : "items-start"}`}>
                {/* Message Bubble */}
                <div
                  className={`p-3.5 sm:p-4 rounded-2xl text-sm leading-relaxed ${
                    msg.sender === "user"
                      ? "bg-cyan-600 text-white shadow-sm rounded-tr-xs ml-auto max-w-xl"
                      : msg.safetyAlert
                      ? "bg-red-50 border border-red-200 text-red-900 rounded-tl-xs shadow-xs"
                      : "bg-white text-slate-800 rounded-tl-xs border border-slate-200 shadow-xs"
                  }`}
                >
                  <CleanClinicalMarkdown content={msg.content} isAdmin={isEffectiveAdmin} />

                  {/* Citations Excerpt Box */}
                  {msg.citations && msg.citations.length > 0 && (
                    <div className="mt-3 pt-3 border-t border-slate-100 space-y-2">
                      <span className="text-[11px] font-semibold text-cyan-700 flex items-center gap-1">
                        <FileText className="w-3.5 h-3.5" />
                        Sumber jawaban:
                      </span>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                        {msg.citations.map((c, i) => (
                          <button
                            key={i}
                            onClick={() => handleViewCitation(c.chunk_id)}
                            className="text-left p-2 rounded-xl bg-slate-50 hover:bg-slate-100 border border-slate-200 text-[11px] text-slate-700 transition-all group flex items-start justify-between gap-2 shadow-2xs"
                          >
                            <div>
                              <div className="font-semibold text-emerald-700 group-hover:text-emerald-800 flex items-center gap-1">
                                <span>[{c.doc_id}]</span>
                                <ExternalLink className="w-3 h-3 text-slate-400 group-hover:text-cyan-600" />
                              </div>
                              <div className="text-[10px] text-slate-500 mt-0.5">Spesialisasi: {c.department}</div>
                            </div>
                            <span className="px-1.5 py-0.5 rounded bg-white border border-slate-200 text-[9px] font-mono text-slate-600 shrink-0">
                              RRF: {c.relevance_score}
                            </span>
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* Scanning Deteksi Bahasa & Triase dihapus dari chat pasien */}
                </div>

                {/* Message Footer Info & Feedback Controls */}
                <div className="flex flex-wrap items-center gap-2 sm:gap-3 px-1 text-[11px] text-slate-500">
                  <span>{msg.timestamp}</span>

                  {/* Doctor/User Feedback Controls */}
                  {msg.sender === "assistant" && (
                    <div className="flex items-center gap-1.5 ml-auto sm:ml-2">
                      <button
                        onClick={() => handleFeedback(msg.id, "LIKE")}
                        className={`p-1.5 rounded-lg border transition ${
                          msg.feedback === "LIKE"
                            ? "bg-emerald-50 border-emerald-200 text-emerald-700"
                            : "bg-white border-slate-200 text-slate-400 hover:text-slate-700 hover:border-slate-300"
                        }`}
                        title="Jawaban membantu"
                      >
                        <ThumbsUp className="w-3.5 h-3.5" />
                      </button>
                      <button
                        onClick={() => handleOpenDislikeModal(msg.id)}
                        className={`p-1.5 rounded-lg border transition ${
                          msg.feedback === "DISLIKE"
                            ? "bg-amber-50 border-amber-200 text-amber-700"
                            : "bg-white border-slate-200 text-slate-400 hover:text-slate-700 hover:border-slate-300"
                        }`}
                        title="Jawaban kurang tepat"
                      >
                        <ThumbsDown className="w-3.5 h-3.5" />
                      </button>

                      {/* Tampilan Status Feedback Pasien (Bukan AI slop/persentase RLHF teknis) */}
                      {msg.feedback === "LIKE" && (
                        <span className="text-[10px] text-emerald-700 font-medium px-2 py-0.5 rounded-full bg-emerald-50 border border-emerald-200">
                          Membantu
                        </span>
                      )}
                      {msg.feedback === "DISLIKE" && (
                        <span className="text-[10px] text-amber-700 font-medium px-2 py-0.5 rounded-full bg-amber-50 border border-amber-200">
                          Masukan Dicatat
                        </span>
                      )}

                      {/* Khusus Admin: Indikator Bobot Penguatan RLHF */}
                      {isEffectiveAdmin && msg.feedback && (
                        <span className="text-[9px] font-mono text-slate-500 bg-slate-100 px-1.5 py-0.5 rounded border border-slate-200">
                          RLHF: {msg.feedback === "LIKE" ? "+1.0" : "-1.0"}
                        </span>
                      )}
                    </div>
                  )}
                </div>
              </div>

              {msg.sender === "user" && (
                <div className="w-8 h-8 rounded-xl bg-slate-200 border border-slate-300 flex items-center justify-center text-slate-600 shrink-0 mt-1 shadow-2xs">
                  <UserIcon className="w-4 h-4" />
                </div>
              )}
            </div>
          ))}

          {isGenerating && (
            <div className="flex gap-2 sm:gap-3 items-center text-xs text-slate-500">
              <div className="w-8 h-8 rounded-xl bg-cyan-600 flex items-center justify-center text-white shrink-0 shadow-xs">
                <PersonAvatar className="w-6 h-6" talking />
              </div>
              <div className="px-3.5 py-2 rounded-2xl bg-white border border-slate-200 shadow-xs flex items-center gap-2">
                <Loader2 className="w-3.5 h-3.5 animate-spin text-cyan-600" />
                <span className="text-slate-700 font-medium text-xs">
                  {loadingStage}
                </span>
              </div>
            </div>
          )}
        </div>

        {/* Guest Consent Banner (UU No. 27/2022) */}
      {currentTier.tier === "GUEST" && !guestConsentDismissed && (
        <div className="mb-2 p-2.5 rounded-xl bg-cyan-50/90 border border-cyan-200 flex items-center justify-between text-xs text-cyan-900 shadow-xs">
          <div className="flex items-center gap-2">
            <ShieldCheck className="w-4 h-4 text-cyan-600 shrink-0" />
            <span className="text-[11px]">
              <strong>Mode Tamu:</strong> Dengan melanjutkan, Anda setuju keluhan Anda diproses tanpa identitas (anonim).
            </span>
          </div>
          <button
            type="button"
            onClick={() => setGuestConsentDismissed(true)}
            className="text-cyan-700 hover:text-cyan-900 text-[11px] font-semibold px-2 py-0.5 rounded hover:bg-cyan-100/70 ml-2 shrink-0 transition"
          >
            Saya Setuju
          </button>
        </div>
      )}
        <form onSubmit={handleSendMessage} className="relative mt-auto">
          <div className="p-2 rounded-2xl border shadow-xs transition bg-white border-slate-300 focus-within:border-cyan-600 focus-within:ring-2 focus-within:ring-cyan-500/10">
            <textarea
              rows={2}
              maxLength={currentTier.maxChars}
              value={inputQuery}
              onChange={(e) => setInputQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  handleSendMessage(e);
                }
              }}
              placeholder="Ceritakan keluhan Anda (contoh: 'Dada saya nyeri sudah 30 menit dan menjalar ke lengan kiri, disertai sesak napas')..."
              className="w-full bg-transparent p-2 text-xs sm:text-sm text-slate-900 placeholder-slate-500 focus:outline-none resize-none"
            />

            <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-slate-100 px-1 sm:px-2">
              <div className="flex items-center gap-1.5 text-xs text-slate-500">
                <span className="text-[11px] text-slate-500 font-medium">Mode:</span>
                <select
                  value={currentTier.tier === "GUEST" ? "fast" : reasoningMode}
                  disabled={currentTier.tier === "GUEST"}
                  onChange={(e) => {
                    const m = e.target.value as "thinking" | "fast";
                    setReasoningMode(m);
                  }}
                  className="bg-slate-50 border border-slate-200 rounded-lg px-2 py-1 text-[11px] text-slate-700 focus:outline-none focus:border-cyan-500 font-semibold disabled:opacity-80"
                >
                  {currentTier.tier === "AUTHENTICATED" && (
                    <option value="thinking">Thinking Mode</option>
                  )}
                  <option value="fast">Fast Mode</option>
                </select>
                {currentTier.tier === "GUEST" ? (
                  <span className="text-[10px] text-slate-400 hidden sm:inline">(Masuk akun untuk Thinking Mode)</span>
                ) : null}
                <span className="text-[10px] text-slate-400 ml-1">
                  {inputQuery.length}/{currentTier.maxChars}
                </span>
              </div>

              <button
                type="submit"
                disabled={!inputQuery.trim() || isGenerating}
                className="py-2.5 px-4 rounded-xl btn-primary disabled:opacity-40 text-white font-semibold text-xs shadow-xs transition flex items-center gap-1.5 ml-auto"
              >
                <span className="hidden sm:inline">Ceritakan Keluhan Anda</span>
                <span className="sm:hidden">Konsultasi</span>
                <Send className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>
        </form>
      </div>

            {/* 2.2 Upgrade Session Modal */}
      {showUpgradeModal && (
        <div className="fixed inset-0 z-50 bg-slate-900/40 flex items-center justify-center p-4">
          <div className="bg-white border border-slate-200 rounded-2xl max-w-md w-full p-6 space-y-4 shadow-sm">
            <h3 className="text-sm font-bold text-slate-900">Simpan Riwayat Chat ke Akun</h3>
            <p className="text-xs text-slate-600 leading-relaxed">
              {user
                ? "Mau menyimpan seluruh percakapan sebagai tamu ini ke akun Anda?"
                : "Agar riwayat chat tersimpan dan bisa dibuka di perangkat lain, silakan masuk atau daftar akun RSUKT."}
            </p>
            <div className="flex items-center justify-end gap-2 pt-2">
              <button
                type="button"
                onClick={() => setShowUpgradeModal(false)}
                className="px-3 py-1.5 text-xs text-slate-600 hover:bg-slate-100 rounded-lg transition"
              >
                Batal
              </button>
              {user ? (
                <button
                  type="button"
                  disabled={isUpgrading}
                  onClick={async () => {
                    setIsUpgrading(true);
                    try {
                      const token = getToken();
                      const res = await fetch(`${API_BASE_URL}/chat/sessions/upgrade`, {
                        method: "POST",
                        headers: {
                          "Content-Type": "application/json",
                          Authorization: `Bearer ${token}`
                        },
                        body: JSON.stringify({
                          guest_session_id: currentSessionId || "guest",
                          messages: messages.map(m => ({ sender: m.sender, content: m.content }))
                        })
                      });
                      if (res.ok) {
                        const data = await res.json();
                        alert(data.message);
                        setShowUpgradeModal(false);
                        fetchSessions();
                      }
                    } catch {
                      alert("Gagal menyimpan riwayat.");
                    } finally {
                      setIsUpgrading(false);
                    }
                  }}
                  className="px-3.5 py-1.5 text-xs btn-primary font-semibold rounded-lg transition"
                >
                  {isUpgrading ? "Menyimpan..." : "Ya, Simpan ke Akun"}
                </button>
              ) : (
                <a
                  href="/login"
                  className="px-3.5 py-1.5 text-xs btn-primary font-semibold rounded-lg transition inline-block"
                >
                  Masuk / Daftar
                </a>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Citation Metadata Modal */}
      {selectedCitation && (
        <div className="fixed inset-0 z-50 bg-slate-900/40 flex items-center justify-center p-4">
          <div className="bg-white border border-slate-200 rounded-2xl max-w-lg w-full p-5 space-y-4 shadow-sm">
            <div className="flex items-center justify-between pb-3 border-b border-slate-200">
              <div className="flex items-center gap-2">
                <FileText className="w-5 h-5 text-emerald-600" />
                <h3 className="text-sm font-bold text-slate-900">Sumber Jawaban</h3>
              </div>
              <button
                onClick={() => setSelectedCitation(null)}
                className="text-slate-400 hover:text-slate-600 p-1"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="space-y-3 text-xs">
              <div className="grid grid-cols-2 gap-2">
                <div className="p-2.5 bg-slate-50 rounded-xl border border-slate-200">
                  <span className="text-slate-500 block text-[10px]">ID Dokumen</span>
                  <span className="font-semibold text-emerald-700">{selectedCitation.dataset_id}</span>
                </div>
                <div className="p-2.5 bg-slate-50 rounded-xl border border-slate-200">
                  <span className="text-slate-500 block text-[10px]">Spesialisasi</span>
                  <span className="font-semibold text-slate-800">{selectedCitation.department}</span>
                </div>
              </div>

              <div className="grid grid-cols-2 gap-2">
                <div className="p-2.5 bg-slate-50 rounded-xl border border-slate-200">
                  <span className="text-slate-500 block text-[10px]">File Sumber</span>
                  <span className="text-slate-700 truncate block">{selectedCitation.source_file}</span>
                </div>
                <div className="p-2.5 bg-slate-50 rounded-xl border border-slate-200">
                  <span className="text-slate-500 block text-[10px]">Status Persetujuan</span>
                  <span className="text-emerald-700 font-semibold">{selectedCitation.approval_status}</span>
                </div>
              </div>

              <div className="p-3 bg-slate-50 rounded-xl border border-slate-200 space-y-1">
                <span className="text-slate-700 font-semibold block text-[10px]">Kutipan Teks Asli (Ground Truth Excerpt):</span>
                <p className="text-slate-700 leading-relaxed max-h-48 overflow-y-auto whitespace-pre-line text-[11px]">
                  {selectedCitation.content_excerpt}
                </p>
              </div>

              <div className="text-[10px] text-slate-500 font-mono">
                Checksum SHA-256: {selectedCitation.checksum?.slice(0, 24)}...
              </div>
            </div>

            <button
              onClick={() => setSelectedCitation(null)}
              className="w-full py-2 bg-slate-100 hover:bg-slate-200 text-slate-800 rounded-xl text-xs font-semibold transition"
            >
              Tutup Rincian Sumber
            </button>
          </div>
        </div>
      )}

      {/* Informed Consent & Compliance Modal (ISO 27001, GDPR, HIPAA, Permenkes No. 12 Tahun 2025) */}
      {showConsentModal && (
        <div className="fixed inset-0 z-50 bg-slate-900/40 flex items-center justify-center p-4">
          <div className="bg-white border border-slate-200 rounded-xl max-w-xl w-full p-5 sm:p-6 space-y-4 shadow-sm max-h-[90vh] flex flex-col">
            <div className="flex items-center justify-between pb-3 border-b border-slate-200">
              <div className="flex items-center gap-2.5">
                <div className="w-8 h-8 rounded-xl bg-cyan-50 border border-cyan-200 flex items-center justify-center text-cyan-700 shadow-2xs">
                  <ShieldCheck className="w-4 h-4 text-emerald-600" />
                </div>
                <div>
                  <h3 className="text-sm font-bold text-slate-900">Persetujuan & Perlindungan Data</h3>
                  <span className="text-[10px] text-slate-500 font-medium">
                    Bagaimana data Anda dijaga
                  </span>
                </div>
              </div>
              <button
                onClick={() => setShowConsentModal(false)}
                className="text-slate-400 hover:text-slate-600 p-1 rounded-lg"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="flex-1 overflow-y-auto space-y-3 pr-1 text-xs text-slate-700 leading-relaxed">
              {/* Standar 1: ISO/IEC 27001:2022 */}
              <div className="p-3 rounded-2xl bg-slate-50 border border-slate-200 space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="font-bold text-slate-900 text-xs flex items-center gap-1.5">
                    <Lock className="w-3.5 h-3.5 text-cyan-600" />
                    1. Data dikirim dan disimpan dengan aman
                  </span>
                  <span className="px-1.5 py-0.2 rounded bg-cyan-100 text-cyan-800 text-[9px] font-mono font-bold">
                    Keamanan
                  </span>
                </div>
                <p className="text-[11px] text-slate-600">
                  Percakapan Anda dienkripsi saat dikirim dan saat disimpan. Hanya orang yang berhak yang bisa mengakses data, dan setiap akses dicatat.
                </p>
              </div>

              {/* Standar 2: HIPAA Safe Harbor § 164.514 */}
              <div className="p-3 rounded-2xl bg-slate-50 border border-slate-200 space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="font-bold text-slate-900 text-xs flex items-center gap-1.5">
                    <Shield className="w-3.5 h-3.5 text-emerald-600" />
                    2. Identitas Anda disamarkan
                  </span>
                  <span className="px-1.5 py-0.2 rounded bg-emerald-100 text-emerald-800 text-[9px] font-mono font-bold">
                    Anonim
                  </span>
                </div>
                <p className="text-[11px] text-slate-600">
                  Sebelum keluhan Anda diproses AI, data pribadi (NIK, nomor rekam medis, nomor BPJS, nomor telepon, tanggal lahir, dan email) otomatis disamarkan.
                </p>
              </div>

              {/* Standar 3: GDPR (EU 2016/679) */}
              <div className="p-3 rounded-2xl bg-slate-50 border border-slate-200 space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="font-bold text-slate-900 text-xs flex items-center gap-1.5">
                    <FileCheck className="w-3.5 h-3.5 text-amber-600" />
                    3. Anda berhak memilih dan menghapus
                  </span>
                  <span className="px-1.5 py-0.2 rounded bg-amber-100 text-amber-800 text-[9px] font-mono font-bold">
                    Hak Anda
                  </span>
                </div>
                <p className="text-[11px] text-slate-600">
                  Data kesehatan Anda hanya diproses jika Anda setuju. Anda bisa menghapus riwayat percakapan kapan saja lewat tombol hapus di daftar riwayat.
                </p>
              </div>

              {/* Standar 4: Permenkes No. 12 Tahun 2025 */}
              <div className="p-3 rounded-2xl bg-cyan-50/70 border border-cyan-200 space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="font-bold text-cyan-950 text-xs flex items-center gap-1.5">
                    <Stethoscope className="w-3.5 h-3.5 text-cyan-700" />
                    4. Asisten ini bukan pengganti dokter
                  </span>
                  <span className="px-1.5 py-0.2 rounded bg-cyan-100 text-cyan-800 text-[9px] font-mono font-bold">
                    Penting
                  </span>
                </div>
                <p className="text-[11px] text-cyan-900 leading-relaxed">
                  Asisten AI ini hanya memberi informasi awal dan <strong>bukan pengganti pemeriksaan langsung oleh dokter</strong>. AI tidak memberi resep obat. Untuk kondisi darurat, segera hubungi IGD 119.
                </p>
              </div>

              {/* Standar 5: UU No. 27 Tahun 2022 (Pelindungan Data Pribadi / UU PDP) */}
              <div className="p-3 rounded-2xl bg-emerald-50/70 border border-emerald-200 space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="font-bold text-emerald-950 text-xs flex items-center gap-1.5">
                    <ShieldCheck className="w-3.5 h-3.5 text-emerald-700" />
                    5. Sesuai Undang-Undang Perlindungan Data Pribadi
                  </span>
                  <span className="px-1.5 py-0.2 rounded bg-emerald-100 text-emerald-800 text-[9px] font-mono font-bold">
                    Aturan Hukum
                  </span>
                </div>
                <p className="text-[11px] text-emerald-900 leading-relaxed">
                  Data kesehatan termasuk <strong>data pribadi yang sensitif</strong>. Data Anda hanya diproses dengan persetujuan Anda, dienkripsi, dan Anda berhak meminta data Anda dihapus (UU No. 27 Tahun 2022).
                </p>
              </div>
            </div>

            <div className="pt-2 border-t border-slate-200 flex items-center justify-between gap-3">
              <span className="text-[10px] text-slate-500 font-medium">
                Persetujuan Anda tersimpan dengan aman.
              </span>
              <button
                type="button"
                onClick={() => setShowConsentModal(false)}
                className="py-2.5 px-5 btn-primary rounded-xl text-xs font-semibold shadow-xs transition"
              >
                Saya Mengerti & Setuju
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Modal Laporkan Jawaban yang Kurang Tepat (RLHF Reinforcement Loop) */}
      {feedbackModalOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-slate-900/40">
          <div className="w-full max-w-lg bg-white border border-slate-200 rounded-xl p-6 shadow-sm space-y-4 animate-in fade-in zoom-in-95 duration-150">
            <div className="flex items-start justify-between pb-3 border-b border-slate-100">
              <div className="flex items-center gap-2.5">
                <div className="w-9 h-9 rounded-xl bg-amber-50 border border-amber-200 flex items-center justify-center text-amber-700">
                  <Stethoscope className="w-4 h-4" />
                </div>
                <div>
                  <h3 className="text-sm font-bold text-slate-900">
                    Laporkan Jawaban yang Kurang Tepat
                  </h3>
                  <p className="text-xs text-slate-500">
                    Bantu tim medis menyempurnakan keakuratan dan kenyamanan asisten edukasi
                  </p>
                </div>
              </div>
              <button
                onClick={() => setFeedbackModalOpen(false)}
                className="p-1 rounded-lg text-slate-400 hover:text-slate-600 hover:bg-slate-100 transition"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="space-y-3">
              <label className="block text-xs font-semibold text-slate-700">
                Pilih Aspek yang Perlu Ditingkatkan:
              </label>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-xs">
                {[
                  { id: "Bahasa terlalu rumit / teknis", label: "Bahasa terlalu rumit / teknis", desc: "Sulit dipahami masyarakat awam" },
                  { id: "Informasi klinis kurang lengkap", label: "Informasi kurang lengkap", desc: "Penjelasan gejala/tindakan minim" },
                  { id: "Rujukan poliklinik kurang tepat", label: "Rujukan spesialisasi meleset", desc: "Departemen poliklinik tidak cocok" },
                  { id: "Kurang relevan dengan keluhan", label: "Kurang relevan", desc: "Menjawab di luar inti pertanyaan" },
                  { id: "Penyampaian kurang empatik", label: "Kurang empatik / kaku", desc: "Gaya bahasa terasa robotik" },
                  { id: "Lainnya / Masukan kustom", label: "Masukan lainnya", desc: "Catatan khusus dari pasien/dokter" },
                ].map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    onClick={() => setFeedbackCategory(opt.id)}
                    className={`text-left p-2.5 rounded-xl border transition flex flex-col gap-0.5 ${
                      feedbackCategory === opt.id
                        ? "bg-cyan-50 border-cyan-500 ring-2 ring-cyan-500/20 text-cyan-900"
                        : "bg-slate-50 hover:bg-slate-100/80 border-slate-200 text-slate-700"
                    }`}
                  >
                    <span className="font-semibold text-xs">{opt.label}</span>
                    <span className="text-[10px] text-slate-500">{opt.desc}</span>
                  </button>
                ))}
              </div>

              <div>
                <label className="block text-xs font-semibold text-slate-700 mb-1">
                  Catatan Tambahan (Opsional):
                </label>
                <textarea
                  rows={2}
                  value={feedbackNotes}
                  onChange={(e) => setFeedbackNotes(e.target.value)}
                  placeholder="Contoh: Tolong berikan instruksi pertolongan pertama yang lebih jelas sebelum ke rumah sakit..."
                  className="w-full p-2.5 bg-slate-50 border border-slate-200 rounded-xl text-xs text-slate-900 placeholder-slate-400 focus:outline-none focus:border-cyan-600 focus:bg-white focus:ring-2 focus:ring-cyan-500/10 transition resize-none"
                />
              </div>
            </div>

            <div className="pt-2 border-t border-slate-100 flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => setFeedbackModalOpen(false)}
                className="px-4 py-2 rounded-xl bg-slate-100 hover:bg-slate-200 text-slate-700 text-xs font-semibold transition"
              >
                Batal
              </button>
              <button
                type="button"
                disabled={isSubmittingFeedback}
                onClick={handleSubmitDislikeModal}
                className="px-4 py-2 rounded-xl btn-primary text-xs font-semibold shadow-sm transition disabled:opacity-50"
              >
                {isSubmittingFeedback ? "Menyimpan Masukan..." : "Kirim Masukan"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Modal Kelola Memori Lintas Sesi (Memory Management + Personalisasi RLHF) */}
      {showMemoryModal && (
        <div className="fixed inset-0 z-50 bg-slate-900/40 flex items-center justify-center p-4">
          <div className="bg-white border border-slate-200 rounded-2xl max-w-2xl w-full p-5 sm:p-6 space-y-4 shadow-sm max-h-[90vh] flex flex-col">
            <div className="flex items-center justify-between pb-3 border-b border-slate-200">
              <div className="flex items-center gap-2.5">
                <div className="w-9 h-9 rounded-xl bg-cyan-50 border border-cyan-200 flex items-center justify-center text-cyan-700">
                  <Database className="w-4 h-4" />
                </div>
                <div>
                  <h3 className="text-sm font-bold text-slate-900">Kelola Memori Asisten</h3>
                  <p className="text-[11px] text-slate-500">
                    Catatan penting dari sesi sebelumnya tetap diingat meskipun riwayat chat dihapus. Gaya RLHF: <strong>{memoryStyle}</strong> ({rlhfFeedbackCount} masukan).
                  </p>
                </div>
              </div>
              <button
                type="button"
                onClick={() => setShowMemoryModal(false)}
                className="p-1 rounded-lg text-slate-400 hover:text-slate-600 hover:bg-slate-100"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <form onSubmit={handleSaveManualMemory} className="grid grid-cols-1 sm:grid-cols-12 gap-2 text-xs">
              <select
                value={newMemoryCategory}
                onChange={(e) => setNewMemoryCategory(e.target.value)}
                className="sm:col-span-3 px-2.5 py-2 rounded-xl border border-slate-200 bg-slate-50 text-slate-800 font-medium"
              >
                <option value="riwayat">Riwayat</option>
                <option value="alergi">Alergi</option>
                <option value="obat">Obat Rutin</option>
                <option value="keluhan">Keluhan</option>
                <option value="preferensi">Preferensi</option>
              </select>
              <input
                type="text"
                value={newMemoryText}
                onChange={(e) => setNewMemoryText(e.target.value)}
                placeholder="Tambah catatan untuk selalu diingat (mis. Alergi obat aspirin atau riwayat asma)..."
                className="sm:col-span-6 px-3 py-2 rounded-xl border border-slate-200 bg-white text-slate-900 placeholder-slate-400 focus:outline-none focus:border-cyan-600"
              />
              <button
                type="submit"
                disabled={!newMemoryText.trim() || isSavingMemory}
                className="sm:col-span-3 btn-primary px-3 py-2 rounded-xl text-xs font-semibold disabled:opacity-50"
              >
                {isSavingMemory ? "Menyimpan..." : "Simpan Memori"}
              </button>
            </form>

            <div className="flex-1 overflow-y-auto space-y-2 pr-1 text-xs">
              {memories.length === 0 ? (
                <div className="p-6 text-center text-slate-500 bg-slate-50 rounded-xl border border-slate-200">
                  Belum ada catatan memori. Mulailah berkonsultasi atau tambahkan catatan di atas agar asisten mengingat konteks Anda antar-sesi.
                </div>
              ) : (
                memories.map((item) => (
                  <div
                    key={item.id}
                    className={`p-3 rounded-xl border transition flex items-start justify-between gap-3 ${
                      item.is_active ? "bg-white border-slate-200" : "bg-slate-50 border-slate-200 opacity-60"
                    }`}
                  >
                    <div className="space-y-1 flex-1 min-w-0">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="px-2 py-0.5 rounded-full bg-cyan-50 border border-cyan-200 text-cyan-800 text-[10px] font-semibold uppercase">
                          {item.category}
                        </span>
                        {item.is_pinned && (
                          <span className="px-1.5 py-0.5 rounded bg-amber-50 border border-amber-200 text-amber-800 text-[10px] font-medium">
                            Disematkan
                          </span>
                        )}
                        <span className="text-[10px] text-slate-400">
                          Diperbarui {item.hit_count}x
                        </span>
                      </div>
                      <p className="text-xs text-slate-800 leading-relaxed break-words">{item.content}</p>
                    </div>
                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        onClick={() => handleToggleMemoryPin(item)}
                        title={item.is_pinned ? "Lepas sematan" : "Sematkan"}
                        className={`p-1.5 rounded-lg border transition ${
                          item.is_pinned
                            ? "bg-amber-50 border-amber-200 text-amber-700"
                            : "bg-slate-50 border-slate-200 text-slate-400 hover:text-slate-700"
                        }`}
                      >
                        <Pin className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => handleToggleMemoryActive(item)}
                        className={`px-2 py-1 rounded-lg border text-[10px] font-semibold transition ${
                          item.is_active
                            ? "bg-emerald-50 border-emerald-200 text-emerald-700"
                            : "bg-slate-100 border-slate-200 text-slate-500"
                        }`}
                      >
                        {item.is_active ? "Aktif" : "Jeda"}
                      </button>
                      <button
                        type="button"
                        onClick={() => handleDeleteMemory(item.id)}
                        title="Hapus memori ini"
                        className="p-1.5 rounded-lg text-slate-400 hover:text-red-600 hover:bg-red-50 transition"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  </div>
                ))
              )}
            </div>

            <div className="pt-2 border-t border-slate-200 flex items-center justify-between gap-2 text-xs">
              {memories.length > 0 ? (
                <button
                  type="button"
                  onClick={handleClearMemories}
                  className="px-3 py-1.5 rounded-xl text-red-600 hover:bg-red-50 font-semibold transition"
                >
                  Hapus Semua Memori
                </button>
              ) : (
                <span className="text-[11px] text-slate-400">Privasi terlindungi (UU PDP No. 27/2022)</span>
              )}
              <button
                type="button"
                onClick={() => setShowMemoryModal(false)}
                className="px-4 py-2 btn-primary rounded-xl text-xs font-semibold ml-auto"
              >
                Selesai
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

