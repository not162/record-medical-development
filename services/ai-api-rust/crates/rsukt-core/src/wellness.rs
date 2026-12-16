use serde::{Deserialize, Serialize};

pub const WELLNESS_SOURCES: &[&str] = &[
    "Kemenkes RI — Pedoman Gizi Seimbang & Isi Piringku",
    "WHO — Guidelines on physical activity and sedentary behaviour (2020)",
    "National Sleep Foundation — Sleep duration recommendations",
    "PMI — Ketentuan donor darah",
];

pub const WELLNESS_DISCLAIMER: &str =
    "Rekomendasi ini bersifat umum dan dihitung otomatis dari biodata Anda tanpa AI/LLM. \
     Bukan pengganti pemeriksaan atau saran dokter.";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Lifestyle {
    pub activity: Option<String>,
    pub sleep_hours: Option<f64>,
    pub water_glasses: Option<i32>,
    pub height_cm: Option<f64>,
    pub weight_kg: Option<f64>,
    pub smoker: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WellnessItem {
    pub title: String,
    pub detail: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WellnessSection {
    pub id: String,
    pub title: String,
    pub items: Vec<WellnessItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WellnessBloodInfo {
    pub blood_type: Option<String>,
    pub can_donate_to: Vec<String>,
    pub can_receive_from: Vec<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WellnessBasis {
    pub age: Option<i32>,
    pub age_group: String,
    pub age_group_label: String,
    pub gender: Option<String>,
    pub blood_type: Option<String>,
    pub conditions: Vec<String>,
    pub missing_fields: Vec<String>,
    pub bmi: Option<f64>,
    pub bmi_category: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WellnessResult {
    pub llm_used: bool,
    pub basis: WellnessBasis,
    pub blood_info: WellnessBloodInfo,
    pub sections: Vec<WellnessSection>,
    pub sources: Vec<String>,
    pub disclaimer: String,
}

fn item(title: &str, detail: &str, reason: &str) -> WellnessItem {
    WellnessItem {
        title: title.to_string(),
        detail: detail.to_string(),
        reason: reason.to_string(),
    }
}

pub fn age_group(age: Option<i32>) -> (&'static str, &'static str) {
    match age {
        None => ("dewasa", "Dewasa (18–59 th)"),
        Some(a) if a < 13 => ("anak", "Anak (< 13 th)"),
        Some(a) if a < 18 => ("remaja", "Remaja (13–17 th)"),
        Some(a) if a < 60 => ("dewasa", "Dewasa (18–59 th)"),
        _ => ("lansia", "Lansia (≥ 60 th)"),
    }
}

pub fn detect_conditions(history: Option<&str>) -> Vec<String> {
    let text = history.unwrap_or("").to_lowercase();
    let specs: &[(&str, &[&str])] = &[
        ("hipertensi", &["hipertensi", "darah tinggi", "tekanan darah tinggi"]),
        ("diabetes", &["diabetes", "kencing manis", "gula darah"]),
        ("kolesterol", &["kolesterol", "dislipidemia"]),
        ("asam_urat", &["asam urat", "gout"]),
        ("maag", &["maag", "gerd", "lambung", "asam lambung"]),
    ];
    specs
        .iter()
        .filter(|(_, words)| words.iter().any(|w| text.contains(*w)))
        .map(|(k, _)| (*k).to_string())
        .collect()
}

pub fn build_recommendations(
    age: Option<i32>,
    gender: Option<&str>,
    blood_type: Option<&str>,
    medical_history: Option<&str>,
    lifestyle: &Lifestyle,
) -> WellnessResult {
    let (group, group_label) = age_group(age);
    let conds = detect_conditions(medical_history);
    let has = |c: &str| conds.iter().any(|x| x == c);

    let mut missing = Vec::new();
    if age.is_none() {
        missing.push("birth_date".to_string());
    }
    if gender.is_none() {
        missing.push("gender".to_string());
    }
    if blood_type.is_none() {
        missing.push("blood_type".to_string());
    }

    // 1. Food
    let mut food = vec![item(
        "Isi Piringku",
        "Setengah piring sayur dan buah, seperempat makanan pokok (nasi, kentang, jagung), seperempat lauk (ikan, telur, tempe, tahu, ayam).",
        "Anjuran gizi seimbang Kemenkes untuk semua usia.",
    )];
    if group == "anak" {
        food.push(item(
            "Susu & protein untuk tumbuh",
            "2–3 porsi susu/olahan susu dan lauk hewani setiap hari, batasi jajanan manis.",
            "Usia anak: masa pertumbuhan.",
        ));
    } else if group == "remaja" {
        food.push(item(
            "Sarapan setiap hari",
            "Sarapan sebelum sekolah: makanan pokok + lauk + buah. Hindari mengganti makan dengan mi instan atau camilan.",
            "Usia remaja: kebutuhan energi dan protein tinggi.",
        ));
    } else if group == "lansia" {
        food.push(item(
            "Protein cukup, tekstur lunak",
            "Lauk berprotein tiap makan (ikan, telur, tahu), sayur dimasak lunak, sumber kalsium seperti susu rendah lemak atau ikan teri.",
            "Usia lansia: menjaga massa otot dan tulang.",
        ));
    }
    if gender == Some("P") && matches!(age, Some(a) if (13..50).contains(&a)) {
        food.push(item(
            "Makanan kaya zat besi",
            "Daging merah tanpa lemak, hati, bayam, kacang-kacangan; makan bersama buah sumber vitamin C.",
            "Perempuan usia subur: kebutuhan zat besi lebih tinggi.",
        ));
    }
    if has("hipertensi") {
        food.push(item(
            "Kurangi garam",
            "Maksimal 1 sendok teh garam per hari; batasi ikan asin, kecap, makanan kaleng dan olahan.",
            "Riwayat tekanan darah tinggi di profil Anda.",
        ));
    }
    if has("diabetes") {
        food.push(item(
            "Atur karbohidrat",
            "Pilih nasi merah/beras campur, porsi makanan pokok tetap, perbanyak sayur, hindari kue dan gorengan manis.",
            "Riwayat diabetes di profil Anda.",
        ));
    }
    if has("kolesterol") {
        food.push(item(
            "Batasi lemak jenuh",
            "Kurangi gorengan, jeroan, santan kental; pilih ikan, kacang-kacangan, dan cara masak rebus/kukus.",
            "Riwayat kolesterol di profil Anda.",
        ));
    }
    if has("asam_urat") {
        food.push(item(
            "Batasi purin tinggi",
            "Kurangi jeroan, seafood, emping, daging merah berlebih.",
            "Riwayat asam urat di profil Anda.",
        ));
    }
    if has("maag") {
        food.push(item(
            "Makan teratur porsi kecil",
            "Makan tepat waktu, hindari makanan terlalu pedas, asam, dan berlemak; jangan langsung berbaring setelah makan.",
            "Riwayat maag/asam lambung di profil Anda.",
        ));
    }
    food.push(item(
        "Batasi gula, garam, lemak",
        "Per hari: gula ≤ 4 sdm, garam ≤ 1 sdt, minyak ≤ 5 sdm (anjuran GGL Kemenkes).",
        "Berlaku untuk semua orang.",
    ));

    // 2. Drink
    let mut drink = vec![item(
        "Air putih sebagai pilihan utama",
        if group == "anak" {
            "Minum 5–6 gelas air putih per hari sesuai usia, hindari minuman manis kemasan."
        } else {
            "Minum ± 8 gelas (2 liter) air putih per hari; tambah jika banyak berkeringat atau cuaca panas."
        },
        "Menjaga hidrasi tubuh dan fungsi ginjal (Kemenkes RI).",
    )];
    if let Some(glasses) = lifestyle.water_glasses {
        if glasses < 6 {
            drink.push(item(
                "Tingkatkan asupan cairan",
                &format!("Saat ini tercatat {} gelas/hari. Tambah bertahap menjadi minimal 7–8 gelas air putih.", glasses),
                "Input kebiasaan minum harian Anda.",
            ));
        }
    }
    if has("maag") {
        drink.push(item(
            "Batasi kafein & soda",
            "Kurangi kopi kental, minuman bersoda, dan teh pekat saat perut kosong.",
            "Riwayat keluhan lambung di profil Anda.",
        ));
    }

    // 3. Activity
    let activity = vec![
        item(
            "Aktivitas fisik rutin",
            if group == "lansia" {
                "Jalan santai, senam lansia, atau peregangan ringan 20–30 menit/hari dengan memperhatikan keseimbangan."
            } else if group == "anak" || group == "remaja" {
                "Aktif bergerak minimal 60 menit/hari (bermain di luar, bersepeda, olahraga sekolah)."
            } else {
                "Minimal 150 menit/minggu aktivitas intensitas sedang (jalan cepat, bersepeda, berenang) + latihan kekuatan 2x/minggu."
            },
            "Rekomendasi aktivitas fisik WHO 2020.",
        ),
        item(
            "Kurangi duduk terlalu lama",
            "Berdiri dan peregangan 2–3 menit setiap 60 menit bekerja di depan layar.",
            "Mengurangi risiko metabolik dan pegal punggung.",
        ),
    ];

    // 4. Sleep
    let recommended_sleep = match group {
        "anak" => "9–11 jam per malam",
        "remaja" => "8–10 jam per malam",
        "lansia" => "7–8 jam per malam",
        _ => "7–9 jam per malam",
    };
    let mut sleep = vec![item(
        "Durasi tidur cukup",
        &format!("Target tidur {} dengan jadwal bangun-tidur yang konsisten setiap hari.", recommended_sleep),
        "Rekomendasi National Sleep Foundation sesuai kelompok usia.",
    )];
    if let Some(sh) = lifestyle.sleep_hours {
        if sh < 6.5 {
            sleep.push(item(
                "Perbaiki kualitas tidur",
                &format!("Durasi tidur saat ini ({:.1} jam) masih kurang. Hentikan penggunaan gawai 30–60 menit sebelum tidur.", sh),
                "Input jam tidur harian Anda.",
            ));
        }
    }

    // 5. Habits
    let mut habits = Vec::new();
    if lifestyle.smoker == Some(true) {
        habits.push(item(
            "Program berhenti merokok",
            "Pertimbangkan layanan konseling berhenti merokok Kemenkes (0-800-177-6565) dan hindari paparan asap rokok di rumah.",
            "Status perokok aktif.",
        ));
    } else {
        habits.push(item(
            "Hindari asap rokok & cek kesehatan berkala",
            "Periksa tekanan darah dan gula darah minimal setahun sekali di Puskesmas/klinik.",
            "Pencegahan dini penyakit tidak menular.",
        ));
    }

    // BMI calculation
    let (bmi, bmi_category) = match (lifestyle.height_cm, lifestyle.weight_kg) {
        (Some(h), Some(w)) if h > 50.0 && w > 10.0 => {
            let hm = h / 100.0;
            let val = ((w / (hm * hm)) * 10.0).round() / 10.0;
            let cat = if val < 18.5 {
                "Berat badan kurang"
            } else if val < 25.0 {
                "Normal (Kemenkes)"
            } else if val < 27.0 {
                "Berat badan berlebih"
            } else {
                "Obesitas"
            };
            (Some(val), Some(cat.to_string()))
        }
        _ => (None, None),
    };

    let (donate_to, receive_from) = match blood_type {
        Some("O-") => (vec!["semua golongan darah".into()], vec!["O-".into()]),
        Some("O+") => (
            vec!["O+".into(), "A+".into(), "B+".into(), "AB+".into()],
            vec!["O+".into(), "O-".into()],
        ),
        Some("A-") => (
            vec!["A-".into(), "A+".into(), "AB-".into(), "AB+".into()],
            vec!["A-".into(), "O-".into()],
        ),
        Some("A+") => (
            vec!["A+".into(), "AB+".into()],
            vec!["A+".into(), "A-".into(), "O+".into(), "O-".into()],
        ),
        Some("B-") => (
            vec!["B-".into(), "B+".into(), "AB-".into(), "AB+".into()],
            vec!["B-".into(), "O-".into()],
        ),
        Some("B+") => (
            vec!["B+".into(), "AB+".into()],
            vec!["B+".into(), "B-".into(), "O+".into(), "O-".into()],
        ),
        Some("AB-") => (
            vec!["AB-".into(), "AB+".into()],
            vec!["AB-".into(), "A-".into(), "B-".into(), "O-".into()],
        ),
        Some("AB+") => (vec!["AB+".into()], vec!["semua golongan darah".into()]),
        _ => (vec![], vec![]),
    };

    WellnessResult {
        llm_used: false,
        basis: WellnessBasis {
            age,
            age_group: group.to_string(),
            age_group_label: group_label.to_string(),
            gender: gender.map(str::to_string),
            blood_type: blood_type.map(str::to_string),
            conditions: conds,
            missing_fields: missing,
            bmi,
            bmi_category,
        },
        blood_info: WellnessBloodInfo {
            blood_type: blood_type.map(str::to_string),
            can_donate_to: donate_to,
            can_receive_from: receive_from,
            note: "Golongan darah tidak menentukan jenis diet; info di atas khusus untuk kesesuaian donor darah PMI.".to_string(),
        },
        sections: vec![
            WellnessSection { id: "food".into(), title: "Makanan & Gizi".into(), items: food },
            WellnessSection { id: "drink".into(), title: "Minuman & Hidrasi".into(), items: drink },
            WellnessSection { id: "activity".into(), title: "Aktivitas Fisik".into(), items: activity },
            WellnessSection { id: "sleep".into(), title: "Pola Tidur".into(), items: sleep },
            WellnessSection { id: "habits".into(), title: "Kebiasaan Sehat".into(), items: habits },
        ],
        sources: WELLNESS_SOURCES.iter().map(|s| (*s).to_string()).collect(),
        disclaimer: WELLNESS_DISCLAIMER.to_string(),
    }
}
