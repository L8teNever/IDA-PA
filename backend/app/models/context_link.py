from datetime import datetime

from sqlalchemy import DateTime, ForeignKey, String, Text
from sqlalchemy.orm import Mapped, mapped_column

from ..db import Base, utcnow
from ._types import new_id


class ContextLink(Base):
    """Kontext-Link /k/<token>: öffnet einen Chat mit Ida, der von Anfang an alles zu einem Thema weiß (z. B. einem Termin).
    Der Text wird beim ersten Öffnen auf den Chat kopiert (Chat.context) – läuft der Link ab, bleibt der Chat samt Kontext nutzbar."""

    __tablename__ = "context_links"

    id: Mapped[str] = mapped_column(String(12), primary_key=True, default=new_id)
    token: Mapped[str] = mapped_column(String(32), unique=True, index=True)
    title: Mapped[str] = mapped_column(String(120))
    context: Mapped[str] = mapped_column(Text, default="")
    event_id: Mapped[str | None] = mapped_column(String(64), default=None)  # Termin im IDA Kalender: wird bei jeder Antwort frisch geholt
    chat_id: Mapped[str | None] = mapped_column(ForeignKey("chats.id", ondelete="SET NULL"), default=None)
    created_by: Mapped[str] = mapped_column(String(32), default="user")
    expires_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True), default=None)  # None = läuft nie ab
    opened_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True), default=None)
    uses: Mapped[int] = mapped_column(default=0)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), default=utcnow)
