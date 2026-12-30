---
title: "Bảng trò chuyện"
description: "Tạo bảng trò chuyện dựa trên thẻ, cấu hình cột khớp điều kiện và di chuyển cuộc trò chuyện qua một quy trình trực quan trong Garcon."
---

Bảng trò chuyện biến thẻ cuộc trò chuyện thành chế độ xem quy trình. Khác với Canvas, vị trí được suy ra từ siêu dữ liệu. Khác với Ticket, mỗi mục trên bảng là một cuộc trò chuyện chứ không phải bản ghi công việc độc lập.

[![Cuộc trò chuyện trong các cột Lên kế hoạch, Xây dựng, Xem xét và Đã kiểm chứng](../../../../../../screenshots/readme-chat-board-light.png)](/screenshots/readme-chat-board-light.png)

## Cấu hình cột {#configure-columns}

Mở **Bảng trò chuyện** từ menu thêm của một cửa sổ không gian làm việc. Tạo một bảng và thêm các cột có tên. Mỗi cột khớp tất cả hoặc bất kỳ thẻ nào được cấu hình của nó.

Một bảng đơn giản có thể dùng các thẻ `backlog`, `implement`, `review` và `done`. Hãy giữ quy tắc cột đủ khác nhau để người xem hiểu vì sao một cuộc trò chuyện xuất hiện ở đó. Giới hạn hiện tại là 50 bảng và 20 cột mỗi bảng.

## Di chuyển một cuộc trò chuyện {#move-a-chat}

Di chuyển một cuộc trò chuyện sẽ thực hiện một lần chuyển đổi thẻ. Hãy xem lại quá trình chuyển đổi trước khi xác nhận, đặc biệt khi một cột khớp nhiều thẻ. Garcon gỡ các thẻ liên quan của cột nguồn và áp dụng lựa chọn ở cột đích, đồng thời giữ lại các thẻ không liên quan.

Chọn **Không có** làm đích để chỉ gỡ thẻ của cột nguồn mà không áp dụng thẻ của cột mới. Cách này hữu ích khi một cuộc trò chuyện không còn thuộc quy trình đó.

Việc di chuyển cuộc trò chuyện không bắt đầu lượt mới, không dừng tác nhân đang hoạt động, không đổi trình thực thi và không gán ticket. Thẻ mô tả trạng thái quy trình; chúng không phải khóa thực thi.

## Giữ bảng hữu ích {#keep-the-board-useful}

Đặt tên cuộc trò chuyện theo công việc nó thể hiện, không chỉ theo tác nhân đã chọn. Lưu trữ các cuộc trò chuyện đã hoàn tất khi chúng không còn cần theo dõi. Nếu một cuộc trò chuyện xuất hiện ngoài mong đợi, hãy kiểm tra thẻ của nó và quy tắc tất cả/bất kỳ của cột trước khi đổi định nghĩa bảng.

Dùng [Ticket](/vi/tickets/) khi công việc phải tồn tại trước khi cuộc trò chuyện bắt đầu, cần gán/phụ thuộc, hoặc phải giữ lịch sử sau khi xóa cuộc trò chuyện. Dùng [Canvas](/vi/canvases/) cho một kế hoạch sắp xếp thủ công.
