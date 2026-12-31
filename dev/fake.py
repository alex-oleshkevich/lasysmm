#!/usr/bin/env python3
"""Поддельные сервисы для живых проверок: модели, поиск, сайт клиента, Инстаграм.

Сценарий модели выбирается по последним словам человека. FAKE_PHOTOS — папка со снимками.
«Найди …» ищет и открывает первый адрес из текста. «адрес словами» в запросе добавляет в текст адрес, которого
нет в ссылках, «без ссылок» убирает ссылки из ответа.
"""
import base64
import hashlib
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from datetime import datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlparse

KEY = "test-key"
DELAY = float(os.getenv("FAKE_DELAY", "2"))
LOG = os.getenv("FAKE_LOG")
PHOTOS = os.getenv("FAKE_PHOTOS", ".")
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 9100
SITE = f"http://127.0.0.1:{PORT}/site"

MODELS = [
    ("google/gemini-helium", "Gemini Helium", ["text", "image"], ["text"], {"prompt": "0.0000015", "completion": "0.0000075"}),
    ("anthropic/claude-opus-5.6", "Claude Opus 5.6", ["text", "image"], ["text"], {"prompt": "0.000004", "completion": "0.00002"}),
    ("openrouter/auto", "Auto Router", ["text", "image"], ["text"], {"prompt": "-1", "completion": "-1"}),
    ("google/gemini-nano-banana-3", "Nano Banana 3", ["text", "image"], ["image", "text"],
     {"prompt": "0.0000015", "completion": "0.0000075", "image_output": "0.00003"}),
    ("google/lyria-4", "Lyria 4", ["text"], ["text", "audio"], {"prompt": "0", "completion": "0", "request": "0.1"}),
    ("recraft/recraft-v4.1-flash", "Recraft V4.1 Flash", ["text"], ["image"], {}),
    ("google/gemini-omni-1.2-flash", "Gemini Omni 1.2 Flash", ["text", "image"], ["text", "video"], {"prompt": "0.0000015", "completion": "0.000009"}),
    ("google/veo-3.1", "Veo 3.1", ["text", "image"], ["video"], {"prompt": "0", "completion": "0"}),
    ("black-forest-labs/flux-video-upscale", "FLUX Video Upscale", ["text", "video"], ["video"], {}),
    ("elevenlabs/scribe-v3", "Scribe v3", ["audio"], ["transcription"], {"prompt": "0.0000555555555556", "completion": "0"}),
    ("openai/whisper-large-v3-turbo", "Whisper Large V3 Turbo", ["audio"], ["transcription"], {"prompt": "0.00000333", "completion": "0"}),
]
VIDEO_PRICES = {
    "google/gemini-omni-1.2-flash": {"duration_seconds_with_audio": "0.104256", "duration_seconds_with_audio_720p": "0.069504"},
    "google/veo-3.1": {"cents_per_second_output": "40"},
}

# Платные заказы: что и в какую модель. Файл lost в папке снимков теряет заказ видео.
# Файл deaf там же: модель не принимает звук. Файл broken: заказ картинки принят, а ответ потерян.
# Файл busy: картинку просят заказать позже, через 15 секунд.
ORDERS = []


def text_of(message):
    content = message.get("content") or ""
    if isinstance(content, str):
        return content
    return "\n".join(part.get("text", "") for part in content)


def is_said(message):
    """Слова человека, а не снимки после look: у тех первой идёт подпись «имя файла»."""
    return message["role"] == "user" and bool(text_of(message).strip()) and not text_of(message).startswith(("«", "Уже готово", "Заказа не было", "Приписка приложения"))


def is_paid_question(message):
    return message["role"] == "assistant" and text_of(message).endswith("Это платно.")


def files_of(system):
    return [line.split(" — ")[0] for line in system.split("# Файлы клиента, новые сверху\n")[-1].splitlines() if "." in line]


def title(text, **more):
    return {"id": "title", "text": text, "x": 0.5, "y": 0.09, "width": 0.92, "size": 0.066,
            "font": "Unbounded", "color": "#1c2a33", **more}


CAPTION = ("Шарф, который не хочется снимать даже дома.\n\nВяжем сами, из мериноса: он мягкий и не колется. "
           "На один уходит два вечера.\n\n#шарфручнойработы #меринос #вяжемсами")
COMMENT = "Есть белый, красный и серый. Какой вам?"


def ideas(files):
    pick = lambda i: files[i % len(files)] if files else None
    return {
        "title": "Шарф к Новому году", "say": "Три захода. Какой ближе?",
        "ideas": [
            {"title": "Портрет", "caption": CAPTION, "comment": COMMENT, "scene": {"format": "post", "slides": [
                {"image": pick(0), "focus_x": 0.35, "focus_y": 0.4, "texts": [title("Зима без колючек")]}]}},
            {"title": "Ручная работа", "caption": CAPTION, "scene": {"format": "post", "slides": [
                {"image": pick(1), "focus_x": 0.4, "shade": 0.25, "texts": [title("Вяжем руками", color="#ffffff", size=0.09, y=0.12)]}]}},
            {"title": "Одна фраза", "caption": CAPTION, "scene": {"format": "post", "slides": [
                {"image": pick(2), "shade": 0.35, "texts": [title("Минус 20. Ноль колючек.", color="#ffffff", size=0.1, y=0.55, align="left")]}]}},
        ],
    }


def texts(said):
    """Подпись и комментарий, которые сейчас на посте."""
    found = re.search(r"^Подпись: (.*?)\nПервый комментарий: (.*?)(?=\n\n(?:Метки|Файлы|Приписка)|\Z)", said, re.M | re.S)
    return found.groups() if found else (CAPTION, COMMENT)


def current(text):
    found = re.findall(r"^Сборка: (.*)$", text, re.M)
    return json.loads(found[-1]) if found else None


def answer(messages):
    """Возвращает (текст, вызовы)."""
    last = max(i for i, m in enumerate(messages) if is_said(m))
    said, after = text_of(messages[last]), messages[last + 1:]
    # Короткое «да» на вопрос приложения о деньгах: человек согласился на то, о чём просил раньше.
    if said.split("\n\n")[0].lower().strip() == "да" and is_paid_question(messages[last - 1]):
        asked = [text_of(m) for m in messages[:last] if is_said(m)]
        wish = next((text for text in reversed(asked) if text.split("\n\n")[0].lower().strip() != "да"), "")
        said = wish + "\n\n" + said
    results = [m for m in after if m["role"] == "tool"]
    files = files_of(text_of(messages[0]))
    stills = [f for f in files if f.endswith(".jpg")]
    words = said.split("\n\n")[0].lower().strip()

    if "Метки:" in said:
        scene, marks = current(said), json.loads(re.search(r"Метки: (.*)", said)[1])["marks"]
        note = ", ".join(mark["text"] for mark in marks)
        if scene["clips"]:
            if results:
                return "Подписал отрезок, буквы жёлтые. Шарф в видео не перекрасить: могу заменить кусок снимком.", []
            for mark in marks:
                if "субтитр" in mark["text"]:
                    scene["subtitles"].append({"from_ms": mark["at_ms"], "to_ms": mark["to_ms"], "text": "Каждый шарф вяжем руками"})
            scene["subtitle_style"] |= {"color": "#ffe14a", "pop": True}
            return "Поставил фразу на отрезок.", [("build", {"note": note[:40], "scene": scene, "comment": "",
                "caption": "Зима бывает мягкой\n\n#шарф #меринос #вяжемсами"})]
        red = any("красн" in mark["text"] for mark in marks)
        if red and not results:
            return "Увеличил заголовок, помещается в одну строку.", [("make_image", {
                "kind": "edit", "prompt": "make the scarf red, keep the knit texture", "references": [scene["slides"][0]["image"]],
                "name": "шарф красный", "format": "post"})]
        if len(results) <= (1 if red else 0):
            if red:
                scene["slides"][0]["image"] = re.search(r"«(.+?)»", text_of(results[0]))[1]
            for mark in marks:
                if "крупн" in mark["text"]:
                    for text in scene["slides"][0]["texts"]:
                        text["size"] = round(text["size"] * 1.28, 3)
            return "Нашёл шарф, перекрасил. Фактура вязки на месте." if red else "Поправил, что просили.", [
                ("build", {"note": note[:40], "scene": scene, "caption": CAPTION, "comment": COMMENT})]
        return "Готово: " + note + ".", []

    if "переставь" in words and current(said):
        # Последний кусок или кадр — в начало. «переставь и сломай» просит файл, которого нет.
        if results:
            return ("Не собралось: " if "Не вышло" in text_of(results[-1]) else "Переставил: ") + text_of(results[-1]), []
        scene = current(said)
        for parts in (scene["clips"], scene["slides"]):
            if parts:
                parts.insert(0, parts.pop())
        if scene["clips"]:
            end = sum(clip["to_ms"] - clip["from_ms"] for clip in scene["clips"])
            scene["subtitles"].append({"from_ms": end - 2000, "to_ms": end, "text": "Дарите тепло"})
        if "сломай" in words:
            scene["clips"][-1]["file"] = "нет такого.mp4"
        return "Последнее ставлю первым.", [("build", {"note": "последнее в начале", "scene": scene, "comment": "",
            "caption": "Зима бывает мягкой\n\n#шарф #меринос #вяжемсами"})]

    if "короче" in words and current(said):
        if not results:
            return "Убрал второй абзац, мысль одна.", [("build", {
                "note": "подпись короче", "scene": current(said), "comment": COMMENT,
                "caption": "Шарф, который не хочется снимать даже дома.\n\n#шарфручнойработы #меринос #вяжемсами"})]
        return "Подпись короче.", []

    if "хештеги в" in words and "комментарий" in words and current(said):
        if not results:
            caption, comment = texts(said)
            body, _, tags = caption.partition("\n\n#")
            return "Переношу хештеги.", [("build", {"note": "хештеги в комментарии", "scene": current(said),
                "caption": body, "comment": f"{comment}\n\n#{tags}"})]
        return "Хештеги теперь в первом комментарии.", []
    # Модель забыла прислать комментарий: прежний должен остаться.
    if "другие хештеги" in words and current(said):
        if not results:
            return "Меняю хештеги.", [("build", {"note": "другие хештеги", "scene": current(said),
                "caption": "Шарф, который не хочется снимать.\n\n#теплыйшарф #вязание"})]
        return "Хештеги новые.", []
    if "без текстов" in words and current(said):
        if not results:
            return "Убираю тексты.", [("build", {"note": "без текстов", "scene": current(said), "caption": "", "comment": ""})]
        return "Текстов нет.", []

    if "записи" in words and "речь" in words:
        return "300-1900 вяжем сами\n2100-3900 меринос не колется", []
    # Наблюдатель: в память идут фразы со словом «всегда», с «везде» — в общую.
    if "Ты ведёшь память" in text_of(messages[0]):
        lines = [line for line in said.split("# Слова человека\n")[-1].splitlines() if "всегда" in line.lower()]
        return "", [("noted", {"client": [line for line in lines if "везде" not in line.lower()],
                               "everyone": [line for line in lines if "везде" in line.lower()]})]
    if "Сожми записи памяти" in text_of(messages[0]):
        return "", [("shortened", {"lines": ["Коротко и без смайлов."]})]
    if system_has(messages, "Подбери темы."):
        return "", [("topics", {"topics": [
            {"title": "Последние заказы к Новому году", "reason": "успеть до 31 декабря"},
            {"title": "Рождественские подарки", "reason": "7 января, пора снимать"},
            {"title": "Почему меринос не колется", "reason": "спрашивают в отзывах"},
            {"title": "Как стирать шарф", "reason": "удачный пост прошлой зимы"}]})]
    if "твоя задача — изучить" in text_of(messages[0]):
        return recon(said, results)
    if "расписание постов" in text_of(messages[0]):
        return plan(text_of(messages[0]), words, results)
    if words.startswith("прочитай"):
        docs = [f for f in files if f.lower().endswith((".pdf", ".docx"))]
        if not results:
            return "Читаю документы.", [("read_file", {"file": f}) for f in docs]
        return "\n\n".join(text_of(r)[:300] for r in results), []
    if words.startswith("поставь") or words.startswith("опубликуй"):
        day = datetime.now() + (timedelta(days=2) if "поставь" in words else timedelta())
        clock = "19:00" if "поставь" in words else day.strftime("%H:%M")
        return "Карточка готова.", [("release", {"date": day.strftime("%Y-%m-%d"), "time": clock,
                                                "say": "Проверьте и подтвердите."})]
    if "обнови документ" in words:
        if not results:
            return "Сверяю документ с сайтом.", [("about", {"section": "Товары", "text": "- Шарф — 110 р., вяжут 2 дня\n- Шапка — 60 р."})]
        return "На сайте новая цена шарфа.", []
    if words.startswith("прочитай "):
        if not results:
            return "Открываю файл.", [("read_file", {"file": said.strip().split(" ", 1)[1]})]
        return text_of(results[0]), []
    if "сколько стоит" in words:
        if not results:
            return "Ищу прайс в папке.", [("list_files", {"query": "прайс"})]
        if len(results) == 1:
            return "Нашёл, читаю.", [("read_file", {"file": text_of(results[0]).splitlines()[0]})]
        return "По прайсу: " + "; ".join(line for line in text_of(results[1]).splitlines() if "р." in line), []
    if words.startswith("запомни"):
        if not results:
            return "Записываю правило.", [("remember", {"text": words.split(" ", 1)[1], "for_all": "для всех" in words})]
        return "Запомнил.", []
    if words.startswith("найди"):
        if not results:
            return "Ищу.", [("search", {"query": words})]
        found = text_of(results[0])
        if len(results) == 1:
            return "Открываю первое.", [("read_page", {"url": re.search(r"https?://\S+", found)[0]})]
        return found.split("\n\n")[-1] + "\n\n" + text_of(results[1]), []
    if "как другие" in words:
        if not results:
            query = "knitted scarf photo" + (" без ссылок" if "без ссылок" in words else "")
            return "Ищу съёмку вязаных вещей.", [("find_references", {"query": query})]
        if "Не вышло" in text_of(results[0]):
            return text_of(results[0]), []
        names = re.findall(r"«([^»]+\.jpg)»", "\n".join(text_of(m) for m in after))
        tricks = ["Город, дневной свет", "Крупная вязка", "Руки за работой", "Только фактура", "Горы, со спины", "Холодный тон"]
        return "Отобрал шесть разных.", [("references", {"say": "Вот что нашёл. Что взять?", "items": [
            {"file": f, "trick": t} for f, t in zip(names, tricks)]})]
    if "карусель" in words:
        if not results:
            return "Вспоминаю, что держит внимание в карусели.", [("open_skill", {"name": "carousel-writer"})]
        if not text_of(results[0]).startswith("# Carousel Writer"):
            return "Скилл не открылся: " + text_of(results[0]), []
        if len(results) == 1:
            return "Смотрю, как писать кадры.", [("open_skill", {"name": "carousel-writer/slide-craft"})]
        if not text_of(results[1]).startswith("# Slide Craft"):
            return "Файл скилла не открылся: " + text_of(results[1]), []
        if len(results) == 2:
            heads = ["Хлеб живёт четыре дня", "Держите в ткани", "Не в плёнке", "Режьте перед едой", "Зачерствел? В гренки"]
            return "На каждом кадре один совет.", [("build", {
                "title": "Как хранить хлеб", "note": "первая", "comment": "",
                "caption": "Хлеб живёт четыре дня, если знать пару мелочей. Сохраните, чтобы не искать.\n\n#хлеб #закваска #пекарня",
                "scene": {"format": "carousel", "slides": [
                    {"image": stills[i % len(stills)], "texts": [title(head, font="Playfair Display", color="#4a2412",
                                                                    box_color="#f7ecda", size=0.09, y=0.1)]}
                    for i, head in enumerate(heads)]}})]
        return "Пять кадров, на каждом один совет.", []
    if "сторис" in words:
        if results and "ig-story" not in text_of(results[0]) or len(results) > 1 and not text_of(results[1]).startswith("# ig-story"):
            return "Скилл не открылся: " + text_of(results[-1]), []
        if len(results) < 2:
            return "Ищу приёмы для сторис.", [("open_skill", {"name": ("stories", "ig-story")[len(results)]})]
        if len(results) == 2:
            return "Собираю вертикальный кадр.", [("build", {
                "title": "Сторис про скидку", "note": "первая", "caption": "", "comment": "",
                "scene": {"format": "story", "slides": [
                    {"image": stills[0], "shade": 0.2, "texts": [title("Минус 20 до вечера", color="#ffffff", size=0.1, y=0.2)]}]}})]
        return "Готово.", []
    if "опрос" in words:
        return "Опрос через сервер Инстаграма не поставить. Нажмите «Скачать» и добавьте его с телефона.", []
    if "субтитр" in words and current(said):
        scene = current(said)
        if not results:
            return "Слушаю запись.", [("listen", {"file": scene["clips"][0]["file"]})]
        heard = text_of(results[0])
        if len(results) > 1 or "Не вышло" in heard:
            return text_of(results[-1]), []
        scene["subtitles"] = [{"from_ms": int(a), "to_ms": int(b), "text": line}
                              for a, b, line in re.findall(r"^(\d+)-(\d+) (.+)$", heard, re.M)]
        return "Ставлю фразы.", [("build", {"note": "субтитры", "scene": scene, "comment": "",
                                           "caption": "Зима бывает мягкой\n\n#шарф #меринос #вяжемсами"})]
    if "заходы" in words and "ролик" in words:
        reel = lambda name, picks: {"title": name, "caption": CAPTION, "scene": {"format": "reel", "clips": [
            {"file": stills[i % len(stills)], "from_ms": 0, "to_ms": 7500 // len(picks)} for i in picks]}}
        sets = [(0, 1, 2), (1, 2, 0), (2, 0, 1)] if not results else [(0, 1, 2), (1,), (2, 0)]
        say = "Три захода на ролик. Какой ближе?"
        return "Собираю три ролика: первый со снегом и прогулкой, второй только **крупная вязка**, третий короче остальных, без лиц.", [("ideas", {"title": "Ролик про шарф", "say": say, "ideas": [
            reel(name, picks) for name, picks in zip(("Снег", "Крупно", "Прогулка"), sets)]})]
    if "ролик" in words:
        if not results:
            return "Смотрю, что в видео.", [("look", {"files": files[:4]})]
        if len(results) == 1:
            lengths = {n: int(ms) for n, ms in re.findall(r"«([^»]+)» — видео (\d+) мс", "\n".join(text_of(m) for m in after))}
            clips = [{"file": n, "from_ms": 0, "to_ms": ms if "целиком" in words else min(ms, 4100)} for n, ms in sorted(lengths.items())]
            if stills and "целиком" not in words:
                clips.append({"file": stills[0], "from_ms": 0, "to_ms": 3900})
            starts = [sum(c["to_ms"] for c in clips[:i]) for i in range(len(clips) + 1)]
            lines = ["Зима бывает мягкой", "Меринос\nне колется", "", "Вяжем сами"]
            subs = [{"from_ms": starts[i], "to_ms": starts[i + 1], "text": lines[i]} for i in range(len(clips)) if i < 4 and lines[i]]
            return "Сильный кадр поставил первым.", [("build", {
                "title": "Ролик к Новому году", "note": "первая", "caption": "Зима бывает мягкой\n\n#шарф #меринос #вяжемсами",
                "comment": "", "scene": {"format": "reel", "clips": clips, "subtitles": subs,
                                         "subtitle_style": {"font": "Unbounded", "size": 0.062}}})]
        return "Собрал. Нажмите на кадр или выделите отрезок на дорожке.", []
    if "найди в библиотеке" in words:
        if not results:
            return "Ищу по описаниям.", [("list_files", {"query": words.split("библиотеке")[1].strip()})]
        return "Нашёл: " + text_of(results[0]), []
    if "нарисуй две" in words:
        # Каждая картинка — свой заказ и свой вопрос; готовую берёт из «Уже готово».
        ready = "\n".join(text_of(m) for m in messages[last:] if text_of(m).startswith("Уже готово"))
        left = [name for name in ("первая", "вторая") if name not in ready][len(results):]
        if left:
            return "Рисую.", [("make_image", {"kind": "photo", "prompt": f"scarf, {name}", "name": name, "format": "post",
                                              "about": name}) for name in left]
        return "Обе картинки в материалах.", []
    if "нарисуй" in words:
        if not results:
            kind = "poster" if "постер" in words else "photo"
            return "Рисую.", [("make_image", {"kind": kind, "prompt": "winter scarf", "name": kind, "format": "post",
                                              "about": "синий шарф на снегу"})]
        return "Нарисовал, файл в материалах.", []
    if "оживи" in words and stills:
        if not results:
            return "Оживляю снимок.", [("make_video", {
                "prompt": "slow push-in, soft snow", "image": stills[0], "seconds": 5, "name": "живой шарф",
                "about": "снег идёт на вязаный шарф"})]
        if "Не вышло" in text_of(results[-1]):
            return "Видео не получилось. " + text_of(results[-1]), []
        if len(results) == 1:
            file = re.search(r"«(.+?)»", text_of(results[0]))[1]
            return "Снег идёт, вязка на месте.", [("build", {
                "title": "Живой шарф", "note": "первая", "caption": CAPTION, "comment": "",
                "scene": {"format": "reel", "clips": [{"file": file, "from_ms": 0, "to_ms": 4000}]}})]
        return "Готово.", []
    if "музык" in words and current(said):
        if not results:
            return "Тёплая гитара, 120 ударов.", [("compose", {"prompt": "warm acoustic guitar, cozy winter, no bells", "bpm": 120, "name": "тёплая",
                                                                   "about": "спокойная гитара для зимы"})]
        if "lyrics" in text_of(results[-1]):
            return "Сервис отказал: " + text_of(results[-1]), []
        if "Не вышло" in text_of(results[-1]):
            return "Модели для музыки нет. Выберите её в настройках или положите свой файл в чат.", []
        if len(results) == 1:
            scene = current(said)
            scene["music"] = {"file": re.search(r"«(.+?)»", text_of(results[0]))[1], "volume": 0.7, "bpm": 120}
            return "Подвинул склейки на долю.", [("build", {"note": "музыка, склейки в такт", "scene": scene,
                "caption": "Зима бывает мягкой\n\n#шарф #меринос #вяжемсами", "comment": ""})]
        return "Сочинил под длину ролика. Склейки в такт.", []

    if any(word in words for word in ("пост", "шарф", "тем", "приём", "меринос", "подарки", "заказ")):
        if not results:
            return "Смотрю, какие снимки есть.", [("look", {"files": files[:4]})]
        seen = [{"file": name, "about": "человек в вязаной шапке"} for name in stills[:1]]
        return f"Снимков {len(files[:4])}, для зимы хорош портрет в шапке.", [("ideas", ideas(stills) | {"seen": seen})]
    return "Понял.", []


def system_has(messages, words):
    return any(words == text_of(m).strip() for m in messages)


def recon(said, results):
    def about(section, text):
        return "about", {"section": section, "text": text}

    steps = [
        ("Открываю сайт, смотрю товары и цены.", [("read_page", {"url": SITE})]),
        ("Вяжут **шарфы** и шапки из мериноса, [сайт](https://petlya.example) свежий, цены видны сразу на первой странице.", [
            ("set_client", {"name": "Петля", "handle": "petlya.wool"}),
            ("save_picture", {"url": SITE + "/logo.jpg", "name": "логотип", "is_avatar": True}),
            ("save_picture", {"url": SITE + "/1.jpg", "name": "шапка со спины"}),
            ("save_picture", {"url": SITE + "/2.jpg", "name": "голубой шарф"}),
            about("Бизнес", f"Мастерская вяжет шарфы, шапки и варежки из мериноса. Работают вдвоём в Минске и [шлют по всей Беларуси]({SITE}).\n\n"
                  "Покупают чаще всего в подарок, поэтому главный сезон начинается в ноябре. Не нашёл, есть ли у мастерской свой магазин."),
            about("Товары", f"- Шарф — 95 р., вяжут 2 дня\n- Шапка — 60 р.\n- Варежки — 45 р.\n\nДоставка по Беларуси занимает [два-три дня]({SITE}).")]),
        ("Цены есть. Ищу отзывы и соседей по нише.", [
            ("search", {"query": "Петля шарфы Минск отзывы"}), ("insta", {"username": "petlya.wool"})]),
        ("Отзывы тёплые, чаще всего спрашивают, не колется ли.", [
            about("Стиль", "Основа спокойная: светло-серый #f1f3f4 и тёмно-синий #1c2a33, яркое пятно одно — красный #a8231b. Заголовки набраны шрифтом Montserrat.\n\n"
                  "Снимают при дневном свете и близко, чтобы была видна вязка."),
            about("Как говорит", "Коротко, на «вы», без восклицаний. «Вяжем сами», «не колется»."),
            about("Отзывы", f"Покупатели [хвалят мягкость и упаковку]({SITE}/reviews), а ругают за долгую доставку перед праздниками."),
            about("Конкуренты", "| Кто | Сильное | Слабое |\n| --- | --- | --- |\n| Тёплый дом | Много видео | Редко отвечают |\n| Нитка | Низкие цены | Плохой свет |"),
            about("Даты", "- 15 ноября — день рождения мастерской"),
            about("Посты", "Лучше всего идут руки за работой и советы по уходу." if "caption" in "".join(text_of(m) for m in results) else "Не нашёл")]),
    ]
    rounds = [1, 7, 9, 15]
    done = sum(1 for count in rounds if len(results) >= count)
    if done < len(steps):
        return steps[done]
    return "Изучил. Главный страх покупателей — «колется», об этом и стоит говорить чаще.", []


def plan(system, words, results):
    posts = re.findall(r"Пост (\d+): «([^»]+)», [^,]+, \S+ (\S+) (\d\d:\d\d), ждёт", system)
    if not posts:
        return "В расписании **пусто**.", []
    post, name, day, clock = posts[0]
    if results:
        return ("Убрал из расписания." if "убери" in words else f"«{name}» теперь на день позже."), []
    if "убери" in words:
        return "", [("unschedule", {"post": int(post)})]
    if "перенеси" in words:
        later = datetime.strptime(day, "%Y-%m-%d") + timedelta(days=1)
        return "", [("move_post", {"post": int(post), "date": later.strftime("%Y-%m-%d"), "time": clock})]
    return "Какой **именно** пост?", []


def film():
    with tempfile.NamedTemporaryFile(suffix=".mp4") as file:
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=720x1280:r=30:d=5",
                        "-pix_fmt", "yuv420p", file.name], check=True)
        return open(file.name, "rb").read()


def tune():
    beat = "0.5*sin(2*PI*(110+55*floor(mod(t,4)))*t)*exp(-6*mod(t,0.5))+0.2*sin(2*PI*330*t)*exp(-3*mod(t,1))"
    return subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"aevalsrc='{beat}':d=20:s=44100",
                           "-f", "mp3", "-"], check=True, stdout=subprocess.PIPE).stdout


PAGE = f"""<!doctype html><html lang="ru"><head><title>Петля — шарфы из мериноса</title>
<style>body{{font-family:Montserrat;color:#1c2a33;background:#f1f3f4}} a{{color:#a8231b}}</style></head><body>
<img src="/site/logo.jpg"><h1>Петля</h1><p>Вяжем шарфы, шапки и варежки сами, вдвоём, в Минске. Меринос не колется.</p>
<ul><li>Шарф — 95 р., вяжем 2 дня</li><li>Шапка — 60 р.</li><li>Варежки — 45 р.</li></ul>
<img src="/site/1.jpg"><img src="/site/2.jpg"><p>Доставка по Беларуси 2–3 дня.</p></body></html>"""


def photos():
    return sorted(f for f in os.listdir(PHOTOS) if f.endswith(".jpg"))


class Insta:
    """Поддельный Graph API. POST /insta/break {"code": 190} ломает публикации, {"code": 0} чинит,
    {"code": 0, "lost": true} публикует, но теряет один ответ, {"code": 0, "mute": true} ломает только комментарии.

    Остальные ключи: "cut": N обрывает N-й запрос отсюда, с "after": true уже после работы, "hold": N держит ответ на него
    20 секунд; "slow": N — столько проверок файл ещё обрабатывается; "forget": true — статус контейнеров неизвестен,
    списки пусты; "refuse": true — человек отказал на странице входа. GET /insta показывает всё, что вышло."""
    containers, posts, comments, broken, lost, mute = {}, [], [], 0, False, False
    calls, cut, after, hold, slow, forget, refuse = [], 0, False, 0, 0, False, False


def recolor(png):
    with tempfile.TemporaryDirectory() as tmp:
        source, made = f"{tmp}/in.jpg", f"{tmp}/out.jpg"
        open(source, "wb").write(png)
        subprocess.run(["ffmpeg", "-v", "error", "-i", source, "-vf", "hue=h=150:s=1.5", "-y", made], check=True)
        return open(made, "rb").read()


class Login:
    """Вход OpenRouter. POST /auth/break {"way": "refuse"} — человек отказал, "code" — код не подошёл, "" — всё хорошо."""
    way = ""
    challenge = ""


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send_json(self, status, value):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def allowed(self):
        if self.headers.get("Authorization") == f"Bearer {KEY}":
            return True
        self.send_json(401, {"error": {"message": "No auth credentials found", "code": 401}})
        return False

    def send_file(self, body, kind):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def graph(self, method, body):
        url = urlparse(self.path)
        parts, query = url.path.split("/")[2:], {k: v[0] for k, v in parse_qs(url.query).items()}
        if parts == ["dialog", "oauth"]:
            given = "error=access_denied" if Insta.refuse else "code=ok"
            self.send_response(302)
            self.send_header("Location", f"{query['redirect_uri']}?{given}&state={query['state']}")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        Insta.calls.append(f"{method} {'/'.join(parts)}")
        n = len(Insta.calls)
        if n == Insta.cut and not Insta.after:
            self.hang_up()
            return
        if Insta.broken and method == "POST":
            self.send_json(400, {"error": {"code": Insta.broken, "message": "Поломка"}})
            return
        if parts == ["oauth", "access_token"]:
            answer = {"access_token": "user-token"}
        elif parts == ["me", "accounts"]:
            answer = {"data": [{"access_token": "page-token", "instagram_business_account": {
                "id": "777", "username": "petlya.wool"}}]}
        elif parts == ["me", "assigned_instagram_accounts"]:
            answer = {"data": [{"id": "777", "username": "petlya.wool"}]}
        elif parts[-1] == "media_publish":
            Insta.posts.append(Insta.containers[body["creation_id"]] | {
                "id": f"m{len(Insta.posts) + 1}", "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S+0000", time.gmtime())})
            Insta.containers[body["creation_id"]]["published"] = True
            answer = {"id": Insta.posts[-1]["id"]}
            if Insta.lost:
                Insta.lost = False
                self.send_json(500, {"error": {"code": 2, "message": "Ответ потерялся"}})
                return
        elif parts[-1] == "media" and method == "POST":
            for field in ("image_url", "video_url"):
                if field in body:
                    with urllib.request.urlopen(body[field]) as file:
                        data = file.read()
                        body = body | {"bytes": len(data), "sha": hashlib.sha256(data).hexdigest()}
            answer = {"id": f"c{len(Insta.containers) + 1}"}
            Insta.containers[answer["id"]] = body
        elif parts[-1] in ("media", "stories"):
            is_story = parts[-1] == "stories"
            answer = {"data": [{"id": p["id"], "caption": p.get("caption", ""), "timestamp": p["timestamp"]} for p in Insta.posts
                               if (p.get("media_type") == "STORIES") == is_story and not Insta.forget]}
        elif parts[-1] == "comments":
            if method == "POST" and Insta.mute:
                self.send_json(400, {"error": {"code": 100, "message": "Комментарии закрыты"}})
                return
            if method == "POST":
                Insta.comments.append({"media": parts[0], "text": body["message"]})
                answer = {"id": "k1"}
            else:
                answer = {"data": [c for c in Insta.comments if c["media"] == parts[0]]}
        elif "business_discovery" in query.get("fields", ""):
            answer = {"business_discovery": {"username": "petlya.wool", "followers_count": 4120, "media_count": 96, "media": {
                "data": [{"caption": "Вяжем сами. Не колется.", "like_count": 210, "comments_count": 14}]}}}
        elif parts[0] in Insta.containers:
            container = Insta.containers[parts[0]]
            container["asked"] = container.get("asked", 0) + 1
            if Insta.forget and container.get("published"):
                self.send_json(400, {"error": {"code": 24, "error_subcode": 2207008, "message": "Нет такого контейнера"}})
                return
            is_ready = container["asked"] > Insta.slow
            answer = {"status_code": "PUBLISHED" if container.get("published") else "FINISHED" if is_ready else "IN_PROGRESS"}
        else:
            answer = {"permalink": f"https://www.instagram.com/p/{parts[0]}/"}
        if n == Insta.cut:
            self.hang_up()
            return
        if n == Insta.hold:
            time.sleep(20)
        self.send_json(200, answer)

    def hang_up(self):
        self.close_connection = True
        self.connection.shutdown(socket.SHUT_RDWR)

    def do_GET(self):
        path = urlparse(self.path).path
        if path.startswith("/v27.0/"):
            self.graph("GET", {})
        elif path == "/orders":
            self.send_json(200, ORDERS)
        elif path == "/auth":
            asked = {name: values[0] for name, values in parse_qs(urlparse(self.path).query).items()}
            Login.challenge = asked["code_challenge"]
            time.sleep(DELAY)
            given = {"error": "access_denied"} if Login.way == "refuse" else {"code": "c0de", "state": asked["state"]}
            self.send_response(302)
            self.send_header("Location", f"{asked['callback_url']}?{urlencode(given)}")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif path == "/insta":
            self.send_json(200, {"posts": Insta.posts, "comments": Insta.comments, "containers": Insta.containers,
                                 "calls": Insta.calls})
        elif path.endswith("/images/search"):
            self.send_json(200, {"results": [
                {"title": n, "url": f"https://example.com/{i}", "properties": {"url": f"{SITE}/{i}.jpg"}}
                for i, n in enumerate(photos())]})
        elif path.endswith("/web/search"):
            self.send_json(200, {"web": {"results": [
                {"title": "Петля — отзывы", "url": SITE + "/reviews", "description": "Мягкий, <strong>не колется</strong>"},
                {"title": "Тёплый дом", "url": SITE, "description": "Вязаные вещи, видео каждый день"}]}})
        elif path in ("/site", "/site/reviews"):
            self.send_file(PAGE.encode(), "text/html; charset=utf-8")
        elif path.startswith("/site/"):
            name = path.split("/")[-1].removesuffix(".jpg")
            files = photos()
            file = files[-1] if name == "logo" else files[int(name) % len(files)]
            self.send_file(open(os.path.join(PHOTOS, file), "rb").read(), "image/jpeg")
        elif path == "/v1/videos/job" and self.allowed():
            if os.path.exists(os.path.join(PHOTOS, "lost")):
                self.send_json(404, {"error": {"code": 404, "message": "Job not found"}})
                return
            time.sleep(DELAY)
            self.send_json(200, {"id": "job", "status": "completed", "usage": {"cost": 0.4}})
        elif path == "/v1/videos/job/content" and self.allowed():
            self.send_file(film(), "video/mp4")
        elif self.path.startswith("/v1/models") and self.allowed():
            self.send_json(200, {"data": [
                {"id": i, "name": n, "architecture": {"input_modalities": a, "output_modalities": o}, "pricing": p}
                for i, n, a, o, p in MODELS]})
        elif path == "/v1/videos/models" and self.allowed():
            self.send_json(200, {"data": [{"id": i, "pricing_skus": p} for i, p in VIDEO_PRICES.items()]})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        # Надиктованное приходит файлом, а не JSON.
        if self.path == "/v1/audio/transcriptions":
            if self.allowed():
                time.sleep(DELAY)
                ORDERS.append(("transcriptions", len(raw)))
                self.send_json(200, {"text": "сделай подпись короче and add a call to action", "usage": {"cost": 0.003}})
            return
        body = json.loads(raw)
        if self.path.startswith("/v27.0/"):
            self.graph("POST", body)
            return
        if self.path == "/insta/hand":
            # Человек выложил пост сам, с телефона.
            Insta.posts.append(body | {"id": f"m{len(Insta.posts) + 1}", "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S+0000", time.gmtime())})
            self.send_json(200, {})
            return
        if self.path == "/insta/break":
            Insta.broken, Insta.lost, Insta.mute = body["code"], body.get("lost", False), body.get("mute", False)
            seen = len(Insta.calls)
            Insta.cut, Insta.hold = (body.get(name, 0) and body[name] + seen for name in ("cut", "hold"))
            Insta.after, Insta.slow = body.get("after", False), body.get("slow", 0)
            Insta.forget, Insta.refuse = body.get("forget", False), body.get("refuse", False)
            self.send_json(200, {})
            return
        if self.path == "/auth/break":
            Login.way = body["way"]
            self.send_json(200, {})
            return
        if self.path == "/v1/auth/keys":
            made = base64.urlsafe_b64encode(hashlib.sha256(body["code_verifier"].encode()).digest()).decode().rstrip("=")
            is_right = body["code"] == "c0de" and made == Login.challenge and Login.way != "code"
            self.send_json(200 if is_right else 403, {"key": KEY} if is_right else {"error": {"message": "Invalid code"}})
            return
        if not self.allowed():
            return
        if self.path == "/v1/images":
            time.sleep(DELAY)
            ORDERS.append(("images", body["model"]))
            if os.path.exists(os.path.join(PHOTOS, "busy")):
                self.send_response(429)
                self.send_header("Retry-After", "15")
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"{}")
                return
            if os.path.exists(os.path.join(PHOTOS, "broken")):
                self.send_json(500, {"error": {"message": "broken", "code": 500}})
                return
            if references := body.get("input_references"):
                picture = recolor(base64.b64decode(references[0]["image_url"]["url"].split(",", 1)[1]))
            else:
                picture = open(os.path.join(PHOTOS, photos()[0]), "rb").read()
            self.send_json(200, {"data": [{"b64_json": base64.b64encode(picture).decode()}], "usage": {"cost": 0.07}})
            return
        if self.path == "/v1/videos":
            ORDERS.append(("videos", body["model"]))
            self.send_json(202, {"id": "job", "status": "pending"})
            return
        messages = body["messages"]
        # Как Gemini: запрос, который кончается репликой модели, не принимает.
        if messages[-1]["role"] == "assistant":
            self.send_json(400, {"error": {"message": "This Gemini model does not support assistant prefill", "code": 400}})
            return
        if any(tool.get("type") == "openrouter:web_search" for tool in body.get("tools", [])):
            time.sleep(DELAY)
            found = f"Петля — отзывы\n{SITE}/reviews\nМягкий, не колется\n\nТёплый дом\n{SITE}\nВязаные вещи, видео каждый день"
            asked = text_of(messages[-1])
            if "адрес словами" in asked:
                found = f"Собрал адрес\n{SITE}/reviews?said=secret\nКак просили\n\n{found}"
            links = [] if "без ссылок" in asked else [
                {"type": "url_citation", "url_citation": {"url": url, "title": "Петля", "start_index": 0, "end_index": 1}}
                for url in (SITE + "/reviews", SITE)]
            self.send_json(200, {"choices": [{"message": {"role": "assistant", "content": found, "annotations": links}}],
                                 "usage": {"server_tool_use_details": {"web_search_requests": 1}, "cost": 0.02}})
            return
        if LOG:
            with open(LOG, "a") as log:
                log.write(re.sub(r"base64,[A-Za-z0-9+/=]+", "base64,…", json.dumps(
                    [*messages[1:], {"model": body["model"], "tools": [tool["function"]["name"] for tool in body.get("tools", [])]}], ensure_ascii=False)) + "\n")
        said = next(text_of(m) for m in reversed(messages) if is_said(m))
        time.sleep(DELAY)
        is_sound = any(part["type"] == "input_audio" for m in messages if isinstance(m.get("content"), list) for part in m["content"])
        if is_sound and os.path.exists(os.path.join(PHOTOS, "deaf")):
            self.send_json(404, {"error": {"message": "No endpoints found that support input audio", "code": 404}})
            return
        for word, status in (("нет денег", 402), ("упади", 500)):
            # «Обнови документ, потом упади» падает уже после первого инструмента.
            if word in said and ("потом" not in said or messages[-1]["role"] == "tool"):
                self.send_json(status, {"error": {"message": word, "code": status}})
                return
        is_music = "audio" in body.get("modalities", [])
        if is_music:
            ORDERS.append(("music", body["model"]))
            if os.path.exists(os.path.join(PHOTOS, "nomusic")):
                self.send_json(400, {"error": {"message": "lyrics of a known song are not allowed", "code": 400}})
                return
        text, calls = ("", []) if is_music else answer(messages)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        deltas = [{"content": text[i:i + 20]} for i in range(0, len(text), 20)]
        if is_music:
            sound = tune()
            deltas = [{"audio": {"data": base64.b64encode(sound[i:i + 40000]).decode()}} for i in range(0, len(sound), 40000)]
        for i, (name, arguments) in enumerate(calls):
            raw = json.dumps(arguments, ensure_ascii=False)
            deltas.append({"tool_calls": [{"index": i, "id": f"call_{time.time_ns()}_{i}",
                                           "function": {"name": name, "arguments": raw[:30]}}]})
            deltas.append({"tool_calls": [{"index": i, "function": {"arguments": raw[30:]}}]})
        chunks = [{"choices": [{"delta": delta}]} for delta in deltas]
        chunks.append({"choices": [{"delta": {}, "finish_reason": "tool_calls" if calls else "stop"}]})
        chunks.append({"choices": [], "usage": {"cost": 0.1 if is_music else 0.011}})
        for chunk in chunks:
            self.wfile.write(f"data: {json.dumps(chunk, ensure_ascii=False)}\n\n".encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.close_connection = True


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
